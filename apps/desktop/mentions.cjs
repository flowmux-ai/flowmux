// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs/promises')
const path = require('node:path')

// Mirror chat_pane/mentions.rs. Only path names cross the project boundary.
// A rapid sequence of queries shares one listing; expire it even if the tab
// is closed, and avoid retaining a separate index for every workspace.
const listings = new Map()
const maxFiles = 20000
const budget = 2 * 1024 * 1024
const maxResults = 20

async function* walk(root, relative = '', depth = 0, remaining = { entries: 40000 }) {
  const dir = await fs.opendir(path.join(root, relative)).catch(() => null)
  if (!dir) return
  for await (const entry of dir) {
    if (--remaining.entries < 0) break
    if (entry.name.startsWith('.') || entry.isSymbolicLink()) continue
    const name = relative + entry.name
    if (entry.isFile()) yield name
    else if (entry.isDirectory() && depth < 6) yield* walk(root, name + '/', depth + 1, remaining)
  }
}

async function list(root, git) {
  let names
  try {
    const output = await git(
      root,
      'ls-files',
      '-z',
      '--cached',
      '--others',
      '--exclude-standard',
      '--',
      '.',
    )
    names = output.split('\0', maxFiles)
  } catch (e) {
    // Never bypass ignore rules by walking a large repo on Git buffer overflow.
    if (e.code === 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER' && typeof e.stdout === 'string')
      names = e.stdout.slice(0, Math.max(0, e.stdout.lastIndexOf('\0'))).split('\0', maxFiles)
    else if (e.code === 'ENOENT' || (e.code === 128 && /not a git repository/i.test(e.stderr)))
      names = walk(root)
    else throw e
  }
  const paths = new Set()
  let count = 0,
    bytes = 0
  for await (const name of names) {
    if (!name || name.startsWith('../') || /[\r\n]/.test(name)) continue
    if (++count > maxFiles) break
    for (let i = name.length; i > 0; ) {
      const part = name.slice(0, i)
      if (paths.has(part)) break
      bytes += Buffer.byteLength(part)
      if (bytes > budget) return [...paths]
      paths.add(part)
      i = name.lastIndexOf('/', i - 2) + 1
    }
  }
  return [...paths]
}

async function mentions(root, query, git) {
  let pending = listings.get(root)
  if (!pending) {
    if (listings.size >= 2) listings.delete(listings.keys().next().value)
    pending = list(root, git)
    listings.set(root, pending)
    const expire = () => {
      if (listings.get(root) === pending) listings.delete(root)
    }
    pending.then(() => setTimeout(expire, 10000).unref(), expire)
  }
  const needle = String(query || '').toLowerCase()
  const results = []
  for (const name of await pending) {
    const lower = name.toLowerCase()
    if (!lower.includes(needle)) continue
    const base = lower.endsWith('/') ? lower.slice(0, -1) : lower
    const rank = base.slice(base.lastIndexOf('/') + 1).startsWith(needle)
      ? 0
      : lower.startsWith(needle)
        ? 1
        : 2
    const size = Buffer.byteLength(name)
    const at = results.findIndex(
      (r) =>
        rank < r.rank || (rank === r.rank && (size < r.size || (size === r.size && name < r.name))),
    )
    if (at >= 0) results.splice(at, 0, { name, rank, size })
    else if (results.length < maxResults) results.push({ name, rank, size })
    if (results.length > maxResults) results.pop()
  }
  return results.map((r) => r.name)
}
module.exports = { mentions }
