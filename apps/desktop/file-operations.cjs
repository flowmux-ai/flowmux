// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs/promises')
const { watch } = require('node:fs')
const path = require('node:path')

function contains(parent, child) {
  const rel = path.relative(parent, child)
  return !path.isAbsolute(rel) && rel !== '..' && !rel.startsWith('..' + path.sep)
}

async function stat(file) {
  try {
    return await fs.lstat(file)
  } catch (e) {
    if (e.code !== 'ENOENT') throw e
  }
}

// Directories whose extension names a package type, as in Finder: "Example copy.app".
const bundles = new Set([
  '.app',
  '.appex',
  '.bundle',
  '.framework',
  '.kext',
  '.playground',
  '.plugin',
  '.rtfd',
  '.xcodeproj',
  '.xcworkspace',
  '.xpc',
])

// As in GTK, only a regular file splits its extension. Any other directory keeps
// its full name, so "app.v1" becomes "app.v1 copy".
async function destination(dir, file, info, signal) {
  const { base, name, ext } = path.parse(file)
  const split =
    ext && (info.isFile() || (info.isDirectory() && bundles.has(ext.toLowerCase())))
  const [stem, tail] = split ? [name, ext] : [base, '']
  let candidate = path.join(dir, base)
  for (let n = 1; await stat(candidate); n++) {
    signal.throwIfAborted()
    const suffix = n === 1 ? ' copy' : ' copy ' + n
    candidate = path.join(dir, stem + suffix + tail)
  }
  return candidate
}

// Recreate links without walking their targets. Only remove entries created by
// this copy on failure. Never recursively remove a pre-existing destination.
async function copyTree(from, to, info, job, created, moved) {
  const { signal } = job.controller
  signal.throwIfAborted()
  if (info.isSymbolicLink()) {
    const type =
      process.platform === 'win32' && (await fs.stat(from)).isDirectory() ? 'dir' : 'file'
    await fs.symlink(await fs.readlink(from), to, type)
    created.push([to, false])
  } else if (info.isDirectory()) {
    await fs.mkdir(to, { mode: info.mode | 0o700 })
    created.push([to, true])
    for await (const child of await fs.opendir(from)) {
      signal.throwIfAborted()
      const file = path.join(from, child.name)
      await copyTree(file, path.join(to, child.name), await fs.lstat(file), job, created, moved)
    }
    if (process.platform !== 'win32') await fs.chmod(to, info.mode)
  } else if (info.isFile()) {
    // Use exclusive creation even after choosing a unique name. A second window
    // may have won the race. Reuse one buffer across the entire operation.
    const buffer = (job.buffer ??= Buffer.allocUnsafe(256 * 1024))
    const input = await fs.open(from, 'r')
    try {
      const source = await input.stat()
      if (source.dev !== info.dev || source.ino !== info.ino || !source.isFile())
        throw Error('Source changed during copy: ' + from)
      const output = await fs.open(to, 'wx', info.mode)
      created.push([to, false])
      try {
        for (;;) {
          signal.throwIfAborted()
          const { bytesRead } = await input.read(buffer)
          if (!bytesRead) break
          let offset = 0
          while (offset < bytesRead) {
            const { bytesWritten } = await output.write(buffer, offset, bytesRead - offset)
            if (!bytesWritten) throw Error('Cannot write file: ' + to)
            offset += bytesWritten
          }
        }
      } finally {
        await output.close()
      }
    } finally {
      await input.close()
    }
  } else {
    throw Error('Unsupported file type: ' + from)
  }
  moved?.push([from, info])
}

// exFAT, some network mounts and FUSE have no hard links. Copy exclusively instead.
const linkUnsupported = (e) => ['EPERM', 'ENOTSUP', 'EOPNOTSUPP', 'ENOSYS'].includes(e.code)

async function transfer(from, to, info, cut, job) {
  const { signal } = job.controller
  if (cut) {
    let moved = true
    try {
      // link is exclusive even where rename replaces files.
      await (info.isDirectory() ? fs.rename(from, to) : fs.link(from, to))
    } catch (e) {
      if (e.code !== 'EXDEV' && (info.isDirectory() || !linkUnsupported(e))) throw e
      moved = false
    }
    if (moved) {
      if (info.isDirectory()) return
      try {
        return await fs.unlink(from)
      } catch (e) {
        await fs.unlink(to).catch(() => {})
        throw e
      }
    }
  }
  const created = []
  const moved = cut ? [] : null
  try {
    await copyTree(from, to, info, job, created, moved)
    signal.throwIfAborted()
  } catch (e) {
    for (const [file, dir] of created.reverse())
      await (dir ? fs.rmdir(file) : fs.unlink(file)).catch(() => {})
    throw e
  }
  // Cross-volume moves are committed only after the full copy succeeds.
  // Refuse to remove changed files or any entries added since the scan.
  if (cut) {
    for (const [file, old] of moved) {
      const now = await fs.lstat(file)
      if (
        now.dev !== old.dev ||
        now.ino !== old.ino ||
        now.size !== old.size ||
        now.mtimeMs !== old.mtimeMs
      )
        throw Error('Source changed during move: ' + file)
    }
    for (const [file, old] of moved) {
      if (old.isDirectory()) await fs.rmdir(file)
      else await fs.unlink(file)
    }
  }
}

const jobs = new Map()
// Folders the file browser has shown. Files copied in one can be pasted in another.
const shown = new Set()
function pruneFileJobs(paths) {
  for (const job of jobs.values()) if (paths.get(job.id) !== job.cwd) job.controller.abort()
}
function fileControl(q) {
  const job = jobs.get(q.job)
  if (!job || job.id !== q.id) return
  if (q.op === 'cancelFiles') job.controller.abort()
  return job.completed
}

// Folders on screen in Files, each watched until it is collapsed or hidden,
// and files on screen in Image Preview, each watched through its folder.
const watched = new Map()
function openWatch(entry) {
  entry.watcher?.close()
  entry.watcher = null
  try {
    entry.watcher = watch(entry.dir, { persistent: false }, (event, name) => {
      // Contents changing ('change') does not alter a listing. A file changes
      // both ways, because many programs save by replacing it.
      if (entry.file ? name && name !== entry.file : event !== 'rename') return
      // A replaced folder needs a new watcher: some systems follow the old one.
      if (name) entry.replaced.add(path.join(entry.dir, name))
      // Wait once per burst, so a folder that keeps changing still refreshes.
      entry.timer ??= setTimeout(() => {
        entry.timer = null
        for (const other of watched.values())
          if (entry.replaced.has(other.dir)) {
            openWatch(other)
            // Changes made around the switch reach neither watcher.
            other.changed()
          }
        entry.replaced.clear()
        entry.changed()
      }, 100)
    })
    // Windows reports a deleted folder this way. Its parent updates the list.
    entry.watcher.on('error', () => entry.watcher?.close())
  } catch {
    // Without a watcher, Refresh still works.
  }
}
async function addWatch(key, changed, locate) {
  if (typeof key !== 'string' || watched.has(key)) throw Error('Invalid watch')
  const entry = { changed, replaced: new Set() }
  watched.set(key, entry)
  try {
    Object.assign(entry, await locate())
  } catch (e) {
    unwatchFolder(key)
    throw e
  }
  // The view can close before its path resolves.
  if (watched.get(key) === entry) openWatch(entry)
}
const watchFolder = (cwd, q, changed) =>
  addWatch(q.watch, changed, async () => {
    const root = await fs.realpath(cwd)
    const dir = await fs.realpath(q.path)
    if (!contains(root, dir)) throw Error('Outside workspace')
    return { dir }
  })
// The caller names a file that is already open, which can be outside the workspace.
const watchFile = (name, key, changed) =>
  addWatch(key, changed, async () => {
    const real = await fs.realpath(name)
    return { dir: path.dirname(real), file: path.basename(real) }
  })
function unwatchFolder(key) {
  const entry = watched.get(key)
  watched.delete(key)
  clearTimeout(entry?.timer)
  entry?.watcher?.close()
}

async function fileOperation(cwd, q) {
  if (
    !['copy', 'cut', 'trash', 'delete'].includes(q.action) ||
    !Array.isArray(q.paths) ||
    !q.paths.length ||
    !q.job ||
    jobs.has(q.job)
  )
    throw Error('Invalid file operation')
  const job = { id: q.id, cwd, controller: new AbortController(), completed: 0 }
  jobs.set(q.job, job)
  const { signal } = job.controller
  const result = { done: [], moved: [], error: '' }
  try {
    const root = await fs.realpath(cwd)
    signal.throwIfAborted()
    const paste = q.action === 'copy' || q.action === 'cut'
    let dir
    if (paste) {
      const target = await fs.realpath(q.path)
      if (!contains(root, target)) throw Error('Outside workspace')
      dir = (await fs.stat(target)).isDirectory() ? target : path.dirname(target)
      if (!contains(root, dir)) throw Error('Outside workspace')
    }
    const roots = paste ? [root, ...shown] : [root]
    const paths = new Set(
      q.paths.map((file) => {
        if (!file || !path.isAbsolute(file) || !roots.some((dir) => path.relative(dir, file) && contains(dir, file)))
          throw Error('Cannot modify the workspace root or outside paths')
        return path.resolve(file)
      }),
    )
    const failed = new Map()
    for (const file of paths) {
      signal.throwIfAborted()
      // A selected folder already covers any selected children.
      let parent = path.dirname(file)
      while (parent !== root && !paths.has(parent) && parent !== path.dirname(parent))
        parent = path.dirname(parent)
      if (!paths.has(parent)) {
        try {
          const info = await stat(file)
          if (info) {
            if (info.isSymbolicLink() || path.relative(file, await fs.realpath(file)))
              throw Error('Cannot modify a linked path: ' + file)
            signal.throwIfAborted()
            if (paste) {
              if (info.isDirectory() && contains(file, dir))
                throw Error('Cannot paste a directory into itself')
              const cut = q.action === 'cut'
              if (!cut || path.relative(path.dirname(file), dir)) {
                const to = await destination(dir, file, info, signal)
                signal.throwIfAborted()
                await transfer(file, to, info, cut, job)
                if (cut) result.moved.push([file, to])
              }
            } else if (q.action === 'trash') await require('electron').shell.trashItem(file)
            else await fs.rm(file, { recursive: true })
          }
        } catch (e) {
          // As in GTK, an item that cannot be deleted does not keep the others.
          if (paste || signal.aborted) throw e
          failed.set(file, e)
          job.completed++
          continue
        }
      } else if (failed.has(parent)) continue
      result.done.push(file)
      job.completed++
    }
    const [first] = failed.values()
    if (first)
      result.error =
        (failed.size > 1 ? 'Delete failed for ' + failed.size + ' items: ' : '') + first.message
  } catch (e) {
    result.error = signal.aborted ? 'Operation cancelled' : e.message
  } finally {
    jobs.delete(q.job)
  }
  return result
}
module.exports = {
  shown,
  contains,
  fileOperation,
  fileControl,
  pruneFileJobs,
  linkUnsupported,
  watchFolder,
  watchFile,
  unwatchFolder,
}
