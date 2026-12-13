// SPDX-License-Identifier: GPL-3.0-or-later
// Read only files named by a retained message or an open editor. In particular,
// never open a RecoveryStore on the source: it prunes and claims older snapshots.
const fs = require('node:fs')
const path = require('node:path')
const { createHash } = require('node:crypto')
const images = require('../attachments.cjs')
const hash = (value) => createHash('sha256').update(value).digest('hex')
const documentLimit = 16 * 1024 * 1024

function dataFile(root, relative, limit) {
  let file = root
  for (const [index, part] of relative.entries()) {
    file = path.join(file, part)
    const meta = fs.lstatSync(file, { throwIfNoEntry: false })
    if (!meta) return
    if (index < relative.length - 1) {
      if (!meta.isDirectory()) throw Error('Expected a private directory: ' + file)
    } else if (!meta.isFile() || meta.size > limit) throw Error('Invalid GTK data file: ' + file)
  }
  return fs.readFileSync(file)
}

// Rust canonicalize returns extended Windows paths. Keep that prefix in the
// hash, including when a deleted file has to be resolved via its last parent.
function identity(file) {
  if (!path.isAbsolute(file)) throw Error('Expected an absolute editor path')
  const missing = []
  while (!fs.lstatSync(file, { throwIfNoEntry: false })) {
    if (path.dirname(file) === file) throw Error('Missing editor root')
    missing.push(path.basename(file))
    file = path.dirname(file)
  }
  return path.toNamespacedPath(path.join(fs.realpathSync.native(file), ...missing.reverse()))
}

function importAssets(source, destination, warnings) {
  const files = [],
    dirs = [],
    stored = new Map()
  const recovery = new Map()
  let recovered = 0
  function write(parts, bytes) {
    let folder = destination
    for (const dir of parts.slice(0, -1)) {
      folder = path.join(folder, dir)
      if (!dirs.includes(folder)) {
        fs.mkdirSync(folder, { mode: 0o700 })
        dirs.push(folder)
      }
    }
    const target = path.join(folder, parts.at(-1))
    const fd = fs.openSync(target, 'wx', 0o600)
    files.push(target)
    try {
      fs.writeFileSync(fd, bytes)
    } finally {
      fs.closeSync(fd)
    }
  }
  function copyImages(row) {
    if (!row.files) return
    let remaining = images.limit
    const valid = []
    for (const id of row.files) {
      if (!images.valid(id)) throw Error('Invalid GTK attachment ID')
      const parts = ['chat-images', id + '.png']
      if (!stored.has(id)) {
        const data = dataFile(source, parts, remaining)
        if (!data) {
          warnings.push('Missing image ' + id)
          continue
        }
        if (images.digest(images.png(data)) !== id) throw Error('GTK image digest mismatch')
        write(parts, data)
        stored.set(id, data.length)
      }
      remaining -= stored.get(id)
      if (remaining < 0) throw Error('GTK attachments exceed 5 MiB')
      valid.push(id)
    }
    if (valid.length) row.files = valid
    else delete row.files
  }
  function editor(id, kind) {
    const root = identity(kind.workspace_root)
    const workspace = hash(root)
    for (const { path: file } of kind.session?.open_files || []) {
      const document = identity(file)
      const relative = path.relative(root, document)
      if (
        !relative ||
        relative === '..' ||
        relative.startsWith('..' + path.sep) ||
        path.isAbsolute(relative)
      )
        throw Error('Editor path is outside its workspace')
      const name = hash(document) + '.json'
      const key = workspace + '/' + name
      if (!recovery.has(key)) recovery.set(key, { workspace, document, name, tabs: new Set() })
      recovery.get(key).tabs.add(id)
    }
  }
  function copyRecovery({ workspace, document, name, tabs }) {
    const folder = ['editor-recovery', workspace]
    const max = 6 * documentLimit + 1024 * 1024
    for (const tab of tabs) {
      const scoped = [...folder, hash(tab) + '-' + name]
      let raw = dataFile(source, scoped, max)
      if (!raw) {
        raw = dataFile(source, [...folder, name], max)
        if (!raw) continue
        if (tabs.size !== 1) throw Error('Ambiguous legacy recovery for ' + document)
      }
      const snapshot = JSON.parse(raw)
      if (
        snapshot.formatVersion !== 1 ||
        snapshot.workspaceId !== workspace ||
        snapshot.identityPath !== document ||
        !/^[0-9a-f]{64}$/.test(snapshot.baseHash) ||
        !Number.isInteger(snapshot.documentVersion) ||
        snapshot.documentVersion < 0 ||
        !['utf8', 'utf8_bom'].includes(snapshot.encoding) ||
        !['lf', 'cr_lf'].includes(snapshot.lineEnding) ||
        typeof snapshot.content !== 'string' ||
        Buffer.byteLength(snapshot.content) > documentLimit
      )
        throw Error('Mismatched GTK recovery for ' + document)
      write(scoped, raw)
      recovered++
    }
  }
  return {
    editor,
    copy(messages) {
      for (const rows of Object.values(messages)) for (const row of rows) copyImages(row)
      for (const item of recovery.values()) copyRecovery(item)
      return { images: stored.size, recoveries: recovered }
    },
    rollback() {
      for (const file of files) fs.rmSync(file, { force: true })
      for (const dir of dirs.reverse()) fs.rmdirSync(dir)
    },
  }
}
module.exports = { importAssets }
