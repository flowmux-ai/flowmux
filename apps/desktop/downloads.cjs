// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')

// One list per browser surface. The selected path stays in the main process.
// A renderer action identifies a row, never a path or shell command.
module.exports = function downloads(update, shell, observe) {
  const rows = new Map()
  let sequence = 0,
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
  function add(item) {
    const id = ++sequence
    const row = {
      id,
      item,
      name: item.getFilename() || 'Preparing download…',
      status: '',
      progress: null,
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
    item.once('done', (_, state) => {
      item.removeListener('updated', progress)
      if (closed) return
      row.item = null
      if (state === 'cancelled' || row.status === 'Cancelling…') row.status = 'Cancelled'
      else if (state === 'completed' && path.isAbsolute(item.getSavePath())) {
        row.file = item.getSavePath()
        row.name = path.basename(row.file)
        row.status = 'Complete'
        row.progress = 1
      } else row.status = 'Failed: interrupted'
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
  return { add, act, close }
}
