// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
const { randomUUID } = require('node:crypto')

// Only the name comes from the page. Strip both path syntaxes, ADS and
// reserved device names even when the system running the client is Unix.
function safeName(suggested) {
  const name = path.win32
    .basename(suggested)
    .replace(/[<>:"|?*\x00-\x1f]/g, '_')
    .replace(/[ .]+$/, '')
  return !name || /^(con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³]) *(\.|$)/i.test(name)
    ? 'download'
    : name
}

// A preview is advisory. When Chromium finishes, retry on collisions
// atomically, including files created by another tab during the transfer.
async function destination(dir, filename, staging) {
  const { name, ext } = path.parse(filename)
  for (let i = 0; ; i++) {
    const file = path.join(dir, i ? name + ' (' + i + ')' + ext : filename)
    if (!staging) {
      try {
        await fs.promises.lstat(file)
        continue
      } catch (e) {
        if (e.code === 'ENOENT') return file
        throw e
      }
    }
    try {
      await fs.promises.link(staging, file)
    } catch (e) {
      if (e.code === 'EEXIST') continue
      if (!require('./file-operations.cjs').linkUnsupported(e)) throw e
      try {
        await fs.promises.copyFile(staging, file, fs.constants.COPYFILE_EXCL)
      } catch (error) {
        if (error.code === 'EEXIST') continue
        throw error
      }
    }
    return file
  }
}

// Windows has no Downloads path while its folder is deleted or on a missing drive.
const folder = (app) => {
  try {
    return app.getPath('downloads')
  } catch {
    return path.join(app.getPath('home'), 'Downloads')
  }
}

// One list per browser surface. The selected path stays in the main process.
// A renderer action identifies a row, never a path or shell command.
module.exports = function downloads(update, shell, observe, defaultDirectory = null) {
  const rows = new Map()
  let sequence = 0,
    directory,
    pending,
    closed = false
  function publish() {
    clearTimeout(pending)
    pending = null
    if (closed) return
    for (const [key, row] of rows) {
      if (rows.size <= 50) break
      if (!row.item) rows.delete(key)
    }
    update(
      Array.from(rows.values(), ({ id, name, status, progress, item }) => ({
        id,
        name,
        status,
        progress,
        active: !!item,
      })),
    )
  }
  function state(row) {
    if (row.item) return row.status === 'Cancelling…' ? 'cancelling' : 'in_progress'
    if (row.file) return 'complete'
    return row.status === 'Cancelled' ? 'cancelled' : 'failed'
  }
  function complete(id) {
    const row = rows.get(id)
    if (!row) throw Error('download ID not found in this tab')
    if (row.item) return false
    if (!row.file) throw Error('download failed or was cancelled')
    return true
  }
  async function control(action, valid) {
    switch (action?.op) {
      case 'directory': {
        if (typeof action.path !== 'string' || !path.isAbsolute(action.path))
          throw Error('download directory must be absolute')
        const dir = await fs.promises.realpath(action.path)
        if (!(await fs.promises.stat(dir)).isDirectory())
          throw Error('download destination must be an existing directory')
        if (closed || !valid()) throw Error('Browser target changed')
        directory = dir
        break
      }
      case 'cancel': {
        const row = rows.get(action.id)
        if (!row?.item || row.status) throw Error('download not found or no longer in progress')
        await act('cancel', action.id)
        break
      }
      case 'list':
        break
      default:
        throw Error('Unknown download operation')
    }
    return {
      directory: directory ?? defaultDirectory,
      downloads: Array.from(rows.values(), (row) => ({
        id: row.id,
        state: state(row),
        path: row.file ?? (row.item ? (row.destination ?? null) : null),
        progress: row.progress ?? 0,
        error: state(row) === 'failed' ? row.status : null,
      })),
    }
  }
  function add(item) {
    const id = ++sequence
    const row = {
      id,
      item,
      name: item.getFilename() || 'Preparing download…',
      status: '',
      progress: null,
    }
    // Like GTK, save to the Downloads folder without asking, so an agent's
    // download never waits on a native Save dialog.
    const dir = directory ?? defaultDirectory
    const filename = safeName(item.getFilename())
    let staging
    if (dir) {
      if (!directory) fs.mkdirSync(dir, { recursive: true })
      row.name = filename
      staging = path.join(dir, '.flowmux-' + randomUUID() + path.extname(filename))
      item.setSavePath(staging)
      destination(dir, filename).then(
        (file) => {
          if (closed || !row.item || row.status) return
          row.destination = file
          row.name = path.basename(file)
          publish()
        },
        () => {},
      ) // The final file operation reports any error.
    }
    rows.set(id, row)
    observe?.(row, true)
    function progress() {
      if (!row.item || closed || row.status) return
      const total = item.getTotalBytes()
      row.progress = total > 0 ? Math.min(1, item.getReceivedBytes() / total) : null
      if (!pending) pending = setTimeout(publish, 150)
    }
    item.on('updated', progress)
    item.once('done', async (_, state) => {
      item.removeListener('updated', progress)
      try {
        if (closed) return
        if (state === 'cancelled' || row.status === 'Cancelling…') row.status = 'Cancelled'
        else if (state === 'completed' && path.isAbsolute(item.getSavePath())) {
          row.status = 'Saving…'
          // Another handler can still choose the path after this one.
          row.file =
            staging && item.getSavePath() === staging
              ? await destination(dir, filename, staging)
              : item.getSavePath()
          row.name = path.basename(row.file)
          row.status = 'Complete'
          row.progress = 1
        } else row.status = 'Failed: interrupted'
      } catch (error) {
        row.status = 'Failed: ' + (error.code || 'cannot save file')
      } finally {
        if (staging) await fs.promises.unlink(staging).catch(() => {})
      }
      if (closed) return
      row.item = null
      observe?.(row, false)
      publish()
    })
    progress()
    publish()
    return id
  }
  async function act(action, id) {
    if (action === 'clear') {
      for (const [key, row] of rows) if (!row.item) rows.delete(key)
      publish()
      return
    }
    const row = rows.get(id)
    if (!row) return
    if (action === 'remove') {
      if (!row.item) rows.delete(id)
      publish()
    } else if (action === 'cancel') {
      if (!row.item || row.status) return
      row.status = 'Cancelling…'
      row.item.cancel()
      publish()
    } else if (row.file && (action === 'open' || action === 'reveal')) {
      const info = await fs.promises.lstat(row.file).catch(() => null)
      if (closed || row !== rows.get(id)) return
      if (!info?.isFile()) {
        row.status = 'File not found'
        delete row.file
        publish()
        return
      }
      if (action === 'reveal') return shell.showItemInFolder(row.file)
      const error = await shell.openPath(row.file)
      if (error) throw Error(error)
    }
  }
  function close() {
    closed = true
    clearTimeout(pending)
    for (const row of rows.values()) if (row.item && !row.status) row.item.cancel()
    rows.clear()
  }
  return { add, act, close, control, complete }
}
module.exports.folder = folder
