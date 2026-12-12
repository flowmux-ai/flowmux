// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs/promises')
const path = require('node:path')
const { execFile } = require('node:child_process')
const { promisify } = require('node:util')
const { createHash, randomUUID } = require('node:crypto')
const hash = (data) => createHash('sha256').update(data).digest('hex')
const limit = 4 * 1024 * 1024
const imageTypes = {
  '.png': 'png',
  '.jpg': 'jpeg',
  '.jpeg': 'jpeg',
  '.gif': 'gif',
  '.webp': 'webp',
  '.bmp': 'bmp',
}
async function fileData(name) {
  const f = await fs.open(name, 'r')
  try {
    const s = await f.stat()
    if (!s.isFile() || s.size > limit) throw Error('Open a regular file up to 4 MiB.')
    const bytes = await f.readFile()
    const version = hash(bytes)
    const type = imageTypes[path.extname(name).toLowerCase()]
    if (type) return { image: 'data:image/' + type + ';base64,' + bytes.toString('base64') }
    if (bytes.includes(0)) throw Error('Binary file')
    const content = new TextDecoder('utf-8', { fatal: true }).decode(bytes)
    return {
      version,
      content,
      bom: bytes.subarray(0, 3).toString('hex') === 'efbbbf',
      name: path.basename(name),
    }
  } finally {
    await f.close()
  }
}
const saving = new Set()
async function writeFile(name, content, version) {
  if (typeof content !== 'string' || Buffer.byteLength(content) > limit)
    throw Error('Invalid file size')
  if (saving.has(name)) throw Error('Save already in progress')
  saving.add(name)
  try {
    const file = await fs.realpath(name)
    const stat = await fs.stat(file)
    if (stat.nlink > 1) throw Error('Cannot replace a hard-linked file')
    const tmp = file + '.' + randomUUID()
    const original = await fileData(file)
    if (!version || version !== original.version)
      throw Error('File changed on disk. Reload before saving.')
    const data = (original.bom ? '\ufeff' : '') + content
    await fs.writeFile(tmp, data, { flag: 'wx', mode: stat.mode })
    try {
      if ((await fileData(file)).version !== version) throw Error('File changed during save')
      await fs.rename(tmp, file)
    } finally {
      await fs.rm(tmp, { force: true })
    }
    return hash(data)
  } finally {
    saving.delete(name)
  }
}
async function git(cwd, ...args) {
  const { stdout } = await promisify(execFile)(
    'git',
    ['--no-pager', '-c', 'core.quotepath=false', ...args],
    { cwd, maxBuffer: limit, timeout: 20000, windowsHide: true },
  )
  return stdout
}
// Read untracked paths without staging them, running Git filters, or following
// symlinks. Keep large repositories from producing unbounded renderer messages.
async function workingDiff(cwd, opts) {
  const base = (await git(cwd, 'rev-parse', '--show-toplevel')).trimEnd()
  const head = await git(base, 'rev-parse', '--verify', '--quiet', 'HEAD').catch((e) => {
    if (e.code === 1) return ''
    throw e
  })
  const tracked = await git(base, 'diff', ...opts, ...(head ? ['HEAD'] : []), '--')
  const staged = head ? '' : await git(base, 'diff', '--cached', ...opts, '--')
  const parts = [tracked, staged]
  let bytes = Buffer.byteLength(tracked) + Buffer.byteLength(staged)
  if (bytes > limit) throw Error('Diff exceeds 4 MiB')
  const files = (await git(base, 'ls-files', '-z', '--others', '--exclude-standard'))
    .split('\0')
    .filter(Boolean)
  if (files.length > 500)
    throw Error('More than 500 untracked files. Narrow the review or update .gitignore.')
  for (const name of files) {
    const file = path.join(base, name)
    const safe = name.replace(/[\r\n\t]/g, (c) => JSON.stringify(c).slice(1, -1))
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
              (text.endsWith('\n') ? '' : '\\\\ No newline at end of file\n')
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
async function worktrees(cwd) {
  const text = await git(cwd, 'worktree', 'list', '--porcelain', '-z')
  return text
    .split('\0\0')
    .filter(Boolean)
    .map((block, i) => {
      const fields = block.split('\0'),
        branch = fields.find((x) => x.startsWith('branch '))
      return {
        path: fields[0].slice(9),
        branch: branch?.replace('branch refs/heads/', '') || 'Detached HEAD',
        locked: i === 0 || fields.some((x) => x.startsWith('locked')),
      }
    })
}
async function project(cwd, q) {
  if (!cwd) throw Error('Select a local workspace')
  const root = await fs.realpath(cwd)
  const checked = async (file) => {
    const target = await fs.realpath(file || root)
    const relative = path.relative(root, target)
    if (relative === '..' || relative.startsWith('..' + path.sep) || path.isAbsolute(relative))
      throw Error('Outside workspace')
    return target
  }
  switch (q.op) {
    case 'mentions': {
      // Git respects ignore rules. Fall back to direct children outside a repository.
      const query = String(q.query || '').toLowerCase()
      const paths = await git(
        root,
        'ls-files',
        '-z',
        '--cached',
        '--others',
        '--exclude-standard',
        '--',
        '.',
      ).then(
        (value) => value.split('\0'),
        async () =>
          (await fs.readdir(root, { withFileTypes: true }))
            .filter((e) => e.isFile() || e.isDirectory())
            .map((e) => e.name + (e.isDirectory() ? '/' : '')),
      )
      const matches = []
      for (const entry of paths) {
        if (
          !entry ||
          entry.startsWith('../') ||
          /[\r\n]/.test(entry) ||
          !entry.toLowerCase().includes(query)
        )
          continue
        matches.push(entry)
        if (matches.length === 10) break
      }
      return matches
    }
    case 'reveal':
      return require('electron').shell.showItemInFolder(await checked(q.path))
    case 'files': {
      const folder = await checked(q.path)
      return (await fs.readdir(folder, { withFileTypes: true }))
        .filter((e) => e.isDirectory() || e.isFile())
        .sort(
          (a, b) =>
            Number(b.isDirectory()) - Number(a.isDirectory()) || a.name.localeCompare(b.name),
        )
        .map((e) => ({ name: e.name, folder: e.isDirectory(), path: path.join(folder, e.name) }))
    }
    case 'create':
    case 'rename':
    case 'trash': {
      const file = await checked(q.path)
      if (q.op !== 'create' && file === root) throw Error('Cannot modify the workspace root')
      if (q.op === 'trash') return require('electron').shell.trashItem(file)
      if (!q.name || /[\\/:*?"<>|\x00-\x1f]/.test(q.name) || /^\.+$/.test(q.name))
        throw Error('Invalid file name')
      const dest = path.join(q.op === 'create' ? file : path.dirname(file), q.name)
      if (q.op === 'create')
        return q.folder ? fs.mkdir(dest) : fs.writeFile(dest, '', { flag: 'wx' })
      if (
        await fs.lstat(dest).then(
          () => true,
          (e) => {
            if (e.code !== 'ENOENT') throw e
            return false
          },
        )
      )
        throw Error('Already exists')
      return fs.rename(file, dest)
    }
    case 'worktrees':
      return worktrees(root)
    case 'addTree': {
      const base = (await git(root, 'rev-parse', '--show-toplevel')).trim()
      if (!/^[a-zA-Z0-9][a-zA-Z0-9._-]{0,79}$/.test(q.branch))
        throw Error('Use a simple branch name')
      const dir = base + '-' + q.branch
      await git(root, 'worktree', 'add', '-b', q.branch, '--', dir, 'HEAD')
      return dir
    }
    case 'removeTree': {
      const found = (await worktrees(root)).find((x) => x.path === q.path && !x.locked)
      if (!found || path.resolve(found.path) === root)
        throw Error('Cannot remove active or locked worktree')
      return git(root, 'worktree', 'remove', '--', found.path)
    }
    case 'status': {
      const status = await git(root, 'status', '--short', '--branch')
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
      return pulls.size ? [...pulls].join(' · ') + '\n' + status : status
    }
    case 'history':
      return (await git(root, 'log', '-30', '--format=%H%x09%s')).trim().split('\n')
    case 'review': {
      const opts = ['--no-ext-diff', '--no-textconv', '--no-color']
      if (q.commit && /^[0-9a-f]{40,64}$/.test(q.commit))
        return git(root, 'show', '--format=', ...opts, q.commit, '--')
      return workingDiff(root, opts)
    }
    default:
      throw Error('Unsupported project operation')
  }
}
module.exports = { project, fileData, writeFile, git }
