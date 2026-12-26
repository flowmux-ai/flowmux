// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs/promises')
const path = require('node:path')
const { execFile } = require('node:child_process')
const { promisify } = require('node:util')
const limit = 4 * 1024 * 1024
const imageTypes = {
  '.png': 'png',
  '.jpg': 'jpeg',
  '.jpeg': 'jpeg',
  '.gif': 'gif',
  '.webp': 'webp',
  '.bmp': 'bmp',
  // An SVG in <img> runs no scripts and loads nothing external.
  '.svg': 'svg+xml',
}
// GTK's image viewer reads at most 16 MiB of Lottie JSON.
const lottieLimit = 16 * 1024 * 1024
// The JSON animation of a .lottie archive: the first under animations/, else
// the last other JSON file, as GTK's image viewer selects it.
async function dotLottie(zip) {
  const end = zip.lastIndexOf(Buffer.from([0x50, 0x4b, 5, 6]))
  if (end < 0) throw Error('Not a .lottie archive')
  let at = zip.readUInt32LE(end + 16),
    selected
  for (let i = zip.readUInt16LE(end + 10); i > 0; i--) {
    if (zip.readUInt32LE(at) !== 0x02014b50) throw Error('Damaged .lottie archive')
    const n = zip.readUInt16LE(at + 28)
    const entry = {
      method: zip.readUInt16LE(at + 10),
      packed: zip.readUInt32LE(at + 20),
      size: zip.readUInt32LE(at + 24),
      offset: zip.readUInt32LE(at + 42),
    }
    const name = zip.toString('utf8', at + 46, at + 46 + n)
    at += 46 + n + zip.readUInt16LE(at + 30) + zip.readUInt16LE(at + 32)
    if (!name.endsWith('.json') || name.endsWith('manifest.json')) continue
    selected = entry
    if (name.startsWith('animations/')) break
  }
  if (!selected) throw Error('No Lottie JSON found in the .lottie archive')
  const { method, packed, size, offset } = selected
  if (size > lottieLimit) throw Error('Lottie JSON exceeds the 16 MiB limit')
  if (offset + 30 > zip.length || zip.readUInt32LE(offset) !== 0x04034b50)
    throw Error('Damaged .lottie archive')
  const start = offset + 30 + zip.readUInt16LE(offset + 26) + zip.readUInt16LE(offset + 28)
  if (start + packed > zip.length || zip.readUInt16LE(offset + 8) !== method)
    throw Error('Damaged .lottie archive')
  const data = zip.subarray(start, start + packed)
  if (method !== 0 && method !== 8) throw Error('Unsupported .lottie compression')
  const json =
    method === 0
      ? data
      : await promisify(require('node:zlib').inflateRaw)(data, { maxOutputLength: lottieLimit })
  if (json.length !== size) throw Error('Damaged .lottie archive')
  return json
}
// GTK's image viewer test for a Lottie animation saved as .json.
function isLottie(value) {
  const positive = (key) => typeof value?.[key] === 'number' && value[key] > 0
  return (
    typeof value?.v === 'string' &&
    Array.isArray(value.layers) &&
    ['w', 'h', 'fr'].every(positive) &&
    typeof value.ip === 'number' &&
    typeof value.op === 'number' &&
    value.op > value.ip
  )
}
// Check the open file before allocating and cap the read even if it grows.
async function previewBytes(name, maximum, message) {
  const f = await fs.open(name, 'r')
  try {
    const s = await f.stat()
    if (!s.isFile() || s.size > maximum) throw Error(message)
    const bytes = Buffer.allocUnsafe(s.size)
    for (let offset = 0; offset < bytes.length; ) {
      const { bytesRead } = await f.read(bytes, offset, bytes.length - offset)
      if (!bytesRead) throw Error('File changed while loading the preview')
      offset += bytesRead
    }
    return bytes
  } finally {
    await f.close()
  }
}
async function imageData(name) {
  const ext = path.extname(name).toLowerCase()
  if (ext === '.json') {
    const bytes = await previewBytes(name, lottieLimit, 'Not a Lottie animation')
    let value
    try {
      value = JSON.parse(bytes.toString('utf8'))
    } catch {}
    if (!isLottie(value)) throw Error('Not a Lottie animation')
    return 'data:application/json;base64,' + bytes.toString('base64')
  }
  if (ext === '.lottie') {
    const zip = await previewBytes(name, lottieLimit, 'Open a .lottie archive up to 16 MiB.')
    return 'data:application/json;base64,' + (await dotLottie(zip)).toString('base64')
  }
  const type = imageTypes[ext]
  if (!type) throw Error('Not an image')
  const vector = ext === '.svg'
  const bytes = await previewBytes(name, vector ? limit : 64 * 1024 * 1024,
    vector ? 'Open an SVG up to 4 MiB.' : 'Open a raster image up to 64 MiB.')
  if (!vector) {
    const { width, height } = require('./dist/image-size.cjs').imageSize(bytes)
    if (!width || !height || width * height * 4 > 64 * 1024 * 1024)
      throw Error('Image exceeds the 64 MiB decoding limit.')
  }
  return 'data:image/' + type + ';base64,' + bytes.toString('base64')
}
async function git(cwd, ...args) {
  const result = promisify(execFile)(
    'git',
    ['--no-pager', '-c', 'core.quotepath=false', ...args],
    { cwd, maxBuffer: limit, timeout: 20000, windowsHide: true },
  )
  result.child.stdin.end()
  return (await result).stdout
}
// Read untracked paths without staging them, running Git filters, or following
// symlinks. Keep large repositories from producing unbounded renderer messages.
async function workingDiff(cwd, opts) {
  const base = (await git(cwd, 'rev-parse', '--show-toplevel')).trimEnd()
  const head = await git(base, 'rev-parse', '--verify', '--quiet', 'HEAD').catch((e) => {
    // Compute the empty tree in the repository's object format without writing it.
    if (e.code === 1) return git(base, 'hash-object', '-t', 'tree', '--stdin')
    throw e
  })
  let files = (await git(base, 'ls-files', '-z', '--others', '--exclude-standard'))
    .split('\0')
    .filter(Boolean)
  if (files.length > 500)
    throw Error('More than 500 untracked files. Narrow the review or update .gitignore.')
  // A file removed only from the index is still untracked on disk. Compare it
  // with its committed version instead of showing a deletion and a new file.
  const removed = new Set(
    (await git(base, 'diff', '--cached', '--name-only', '--no-renames', '--diff-filter=D', '-z', head.trim(), '--')).split('\0'),
  )
  const kept = files.filter((name) => removed.has(name))
  files = files.filter((name) => !removed.has(name))
  const parts = [
    await git(base, 'diff', ...opts, head.trim(), '--', ...(kept.length ? ['.'] : []),
      ...kept.map((name) => ':(exclude,literal)' + name)),
  ]
  for (const name of kept)
    parts.push(await git(base, 'diff', ...opts, head.trim() + ':' + name, './' + name))
  let bytes = Buffer.byteLength(parts.join(''))
  if (bytes > limit) throw Error('Diff exceeds 4 MiB')
  for (const name of files) {
    const file = path.join(base, name)
    // Escape control characters as Git does, so staging keeps the same name.
    const safe = name.replace(/[\x00-\x1f\x7f]/g, (c) => {
      const letter = 'abtnvfr'[c.charCodeAt(0) - 7]
      return '\\' + (letter || c.charCodeAt(0).toString(8).padStart(3, '0'))
    })
    const header = 'diff --git a/' + safe + ' b/' + safe + '\n'
    let body
    try {
      const stat = await fs.lstat(file)
      if (!stat.isFile()) body = 'Untracked link or directory\n'
      else if (stat.size > Math.min(512 * 1024, limit - bytes))
        body = 'Untracked file too large for inline preview\n'
      else {
        const data = await fs.readFile(file)
        if (data.includes(0)) body = 'Binary file\n'
        else {
          const text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(data)
          const lines = text.split('\n')
          if (!lines.at(-1)) lines.pop()
          body = 'new file mode ' + (stat.mode & 0o111 ? '100755' : '100644') + '\n'
          if (lines.length)
            body +=
              '--- /dev/null\n+++ b/' +
              safe +
              '\n@@ -0,0 +1,' +
              lines.length +
              ' @@\n+' +
              lines.join('\n+') +
              '\n' +
              (text.endsWith('\n') ? '' : '\\ No newline at end of file\n')
        }
      }
    } catch (e) {
      if (e.code === 'ENOENT') continue
      body = 'Cannot preview this file\n'
    }
    bytes += Buffer.byteLength(header + body)
    if (bytes > limit) throw Error('Diff exceeds 4 MiB')
    parts.push(header + body)
  }
  return parts.join('')
}
async function worktrees(cwd, spaces) {
  const list = ['worktree', 'list', '--porcelain']
  const text = await git(cwd, ...list, '-z').catch(async (e) => {
    // Ubuntu 22.04 ships Git 2.34, which predates -z here.
    if (e.code !== 129) throw e
    return (await git(cwd, ...list)).replaceAll('\n', '\0')
  })
  const trees = text
    .split('\0\0')
    .filter(Boolean)
    .map((block, i) => {
      const fields = block.split('\0'),
        branch = fields.find((x) => x.startsWith('branch '))
      const reason = key => fields.find(x => x === key || x.startsWith(key + ' '))?.slice(key.length).trim()
      const lock = reason('locked'), stale = reason('prunable')
      return {
        path: fields[0].slice(9),
        head: reason('HEAD'),
        lock,
        pruneReason: stale,
        reason: i === 0 ? 'Main worktree' : lock != null ? 'Locked ' + lock :
          stale != null ? 'Prunable ' + stale : '',
        prunable: stale != null,
        branch: branch?.replace('branch refs/heads/', '') || 'Detached HEAD',
        locked: i === 0 || lock != null,
      }
    })
  if (spaces) for (const tree of trees) {
    if (tree.prunable || !tree.head) continue
    try {
      if (!tree.locked && await worktreeInUse(tree.path, spaces)) {
        tree.locked = true
        tree.reason = 'Close tabs and workspaces using this worktree before removal'
      }
      const info = await git(cwd, 'show', '-s', '--format=%cs%x00%cI%x00%s', tree.head)
      const [date, committed, subject] = info.trimEnd().split('\0')
      Object.assign(tree, { date, committed, subject })
      const changes = await git(tree.path, '--no-optional-locks', 'status', '--porcelain=v1', '-z', '-uall')
      let staged = 0, unstaged = 0, untracked = 0
      const rows = changes.split('\0')
      for (let i = 0; i < rows.length && rows[i]; i++) {
        const [x, y] = rows[i]
        if (x === '?') { untracked++; continue }
        if (x !== ' ') staged++
        if (y !== ' ') unstaged++
        if (/[RC]/.test(x + y)) i++
      }
      tree.changes = { staged, unstaged, untracked }
    } catch { tree.warning = 'Status unavailable' }
  }
  return trees
}
// Saved roots can still refer to a removed subfolder of a linked checkout.
async function resolvedRoot(dir) {
  try {
    return await fs.realpath(dir)
  } catch (error) {
    const parent = path.dirname(dir)
    if (error.code !== 'ENOENT' || parent === dir) throw error
    return path.join(await resolvedRoot(parent), path.basename(dir))
  }
}
async function worktreeInUse(tree, spaces) {
  const roots = new Set()
  function collect(node) {
    if (node.kind === 'leaf') {
      for (const { kind } of node.content.surfaces) {
        roots.add(kind.cwd)
        roots.add(kind.workspace_root)
        if (kind.type === 'editor') {
          roots.add(kind.session?.active_file)
          for (const file of kind.session?.open_files || []) roots.add(file.path)
        }
      }
    } else {
      collect(node.first)
      collect(node.second)
    }
  }
  for (const w of spaces) {
    roots.add(w.cwd)
    collect(w.root)
  }
  const inside = (base, dir) => {
    const rel = path.relative(base, dir)
    return rel !== '..' && !rel.startsWith('..' + path.sep) && !path.isAbsolute(rel)
  }
  const target = await resolvedRoot(tree)
  for (const dir of roots) {
    if (dir && (inside(tree, dir) || inside(target, await resolvedRoot(dir)))) return true
  }
  return false
}
async function project(cwd, q, spaces) {
  if (q.op === 'cancelFiles' || q.op === 'fileProgress')
    return require('./file-operations.cjs').fileControl(q)
  if (q.op === 'quickOpen') {
    const { contains } = require('./ssh-ports.cjs')
    const space = spaces().find((w) => contains(w.root, q.id))
    if (!space?.cwd || space.ssh) return []
    const { stdout } = await promisify(execFile)(require('./transport.cjs').binary(), ['--quick-open'], {
      cwd: space.cwd,
      windowsHide: true,
      timeout: 10000,
      maxBuffer: 8 * 1024 * 1024,
    })
    return JSON.parse(stdout).map((name) => ({
      label: name.split(path.sep).join('/'),
      path: path.join(space.cwd, name),
    }))
  }
  if (!cwd) throw Error('Select a local workspace')
  if (q.op === 'fileOperation') return require('./file-operations.cjs').fileOperation(cwd, q)
  const root = await fs.realpath(cwd)
  const checked = async (file) => {
    const target = await fs.realpath(file || root)
    const relative = path.relative(root, target)
    if (relative === '..' || relative.startsWith('..' + path.sep) || path.isAbsolute(relative))
      throw Error('Outside workspace')
    return target
  }
  switch (q.op) {
    case 'mentions':
      return require('./mentions.cjs').mentions(root, q.query, git)
    case 'reveal': {
      const file = await checked(q.path)
      return require('electron').shell.showItemInFolder(file)
    }
    case 'openExternally': {
      const file = await checked(q.path)
      const failure = await require('electron').shell.openPath(file)
      if (failure) throw Error(failure)
      return
    }
    case 'fileKind': {
      const file = await checked(q.path)
      const ext = path.extname(file).toLowerCase()
      if (imageTypes[ext] || ext === '.lottie') return 'image'
      const info = await fs.stat(file)
      if (!info.isFile()) throw Error('Expected a regular file')
      // The editor opens only UTF-8 text up to 16 MiB, so check as GTK does.
      if (info.size > 16 * 1024 * 1024) return 'binary'
      const handle = await fs.open(file, 'r')
      try {
        const { buffer, bytesRead } = await handle.read(Buffer.alloc(8192), 0, 8192, 0)
        if (bytesRead >= 2 && [0xfffe, 0xfeff].includes(buffer.readUInt16LE(0))) return 'text'
        const bytes = buffer.subarray(0, bytesRead)
        if (bytes.includes(0)) return 'binary'
        try {
          // Streaming accepts a character cut off at the end of the sample.
          new TextDecoder('utf-8', { fatal: true }).decode(bytes, { stream: true })
          return 'text'
        } catch {
          return 'binary'
        }
      } finally { await handle.close() }
    }
    case 'followLink': {
      const target = await checked(q.path)
      const stat = await fs.stat(target)
      if (!stat.isFile() && !stat.isDirectory()) throw Error('Unsupported link target')
      return { path: target, folder: stat.isDirectory() }
    }
    case 'files': {
      const folder = await checked(q.path)
      require('./file-operations.cjs').shown.add(root)
      // GTK groups folders first, then compares lowercase UTF-8 names.
      // The system locale can otherwise change Shift-selection ranges.
      return (await fs.readdir(folder, { withFileTypes: true }))
        .filter((e) => e.isDirectory() || e.isFile() || e.isSymbolicLink())
        .map((e) => ({
          name: e.name,
          folder: e.isDirectory(),
          ...(e.isSymbolicLink() ? { link: true } : {}),
          key: Buffer.from(e.name.toLowerCase()),
        }))
        .sort((a, b) => Number(b.folder) - Number(a.folder) || a.key.compare(b.key))
        .map(({ key, ...row }) => ({ ...row, path: path.join(folder, row.name) }))
    }
    case 'create':
    case 'rename':
    case 'trash': {
      if (q.op !== 'create' && (await fs.lstat(q.path)).isSymbolicLink())
        throw Error('Cannot modify a linked path')
      const file = await checked(q.path)
      if (q.op !== 'create' && file === root) throw Error('Cannot modify the workspace root')
      if (q.op === 'trash') return require('electron').shell.trashItem(file)
      if (!q.name || /[\\/:*?"<>|\x00-\x1f]/.test(q.name) || /^\.+$/.test(q.name))
        throw Error('Invalid file name')
      const dest = path.join(q.op === 'create' ? file : path.dirname(file), q.name)
      if (q.op === 'create')
        return q.folder ? fs.mkdir(dest) : fs.writeFile(dest, '', { flag: 'wx' })
      const existing = await fs.lstat(dest).catch((e) => {
        if (e.code !== 'ENOENT') throw e
      })
      if (existing) {
        // On a case-insensitive volume README.md also finds readme.md itself. A
        // hard link has the same inode, but then the folder lists the new name.
        const source = await fs.lstat(file)
        if (
          existing.dev !== source.dev ||
          existing.ino !== source.ino ||
          (await fs.readdir(path.dirname(file))).includes(q.name)
        )
          throw Error('Already exists')
      }
      return fs.rename(file, dest)
    }
    case 'worktrees':
      return worktrees(root, spaces?.() || [])
    case 'addTree': {
      const base = (await git(root, 'rev-parse', '--show-toplevel')).trim()
      if (!/^[a-zA-Z0-9][a-zA-Z0-9._-]{0,79}$/.test(q.branch))
        throw Error('Use a simple branch name')
      const dir = base + '-' + q.branch
      await git(root, 'worktree', 'add', '-b', q.branch, '--', dir, 'HEAD')
      return dir
    }
    case 'checkTree':
    case 'removeTree': {
      const found = (await worktrees(root)).find((x) => x.path === q.path && !x.locked)
      if (!found || path.resolve(found.path) === root)
        throw Error('Cannot remove active or locked worktree')
      // Recheck the live layout after confirmation, including forced removal.
      if (await worktreeInUse(found.path, spaces()))
        throw Error(
          'Cannot remove worktree. Close tabs and workspaces using this worktree before removal.',
        )
      if (q.op === 'checkTree') return
      // Force only after the user confirmed GTK's "Force remove dirty worktree?".
      return git(
        root,
        'worktree',
        'remove',
        ...(q.force === true ? ['--force'] : []),
        '--',
        found.path,
      )
    }
    case 'status': {
      // Keep upstream and ahead/behind information, even when Git forces terminal colors.
      const status = await git(root, '-c', 'color.status=false', 'status', '--short', '--branch')
      const [header, ...files] = status.trimEnd().split('\n')
      // Match only fetched PR head refs. Opening the panel must never contact a remote.
      const refs = await git(
        root,
        'for-each-ref',
        '--points-at=HEAD',
        '--format=%(refname)',
        'refs/pull',
        'refs/remotes',
      ).catch(() => '')
      const pulls = new Set()
      for (const ref of refs.split('\n')) {
        const match = /^refs\/(?:remotes\/[^/]+\/)?pull\/(\d+)\/head$/.exec(ref)
        if (match) pulls.add('PR #' + match[1])
      }
      return {
        branch: header.replace(/^## /, '').replace('...', ' → '),
        pulls: [...pulls],
        files: files.join('\n'),
      }
    }
    case 'history':
      return (await git(root, 'log', '-50', '--skip=' + (Number.isSafeInteger(q.skip) && q.skip >= 0 ? q.skip : 0),
        '--format=%H%x09%s')).trimEnd().split('\n').filter(Boolean)
    case 'review': {
      const opts = ['--no-ext-diff', '--no-textconv', '--no-color', '--src-prefix=a/', '--dst-prefix=b/']
      // Compare a commit with its first parent, as GTK does, so a merge shows its changes.
      // `-m --first-parent` predates Git 2.31's --diff-merges; pin what -m means there.
      if (q.commit && /^[0-9a-f]{40,64}$/.test(q.commit))
        return git(
          root,
          '-c',
          'log.diffMerges=separate',
          'show',
          '--format=',
          '-m',
          '--first-parent',
          ...opts,
          q.commit,
          '--',
        )
      return workingDiff(root, opts)
    }
    default:
      throw Error('Unsupported project operation')
  }
}
module.exports = { previewBytes, project, imageData, git }
