// SPDX-License-Identifier: GPL-3.0-or-later
// Match chat_runtime/images.rs. A transcript contains the first 16 digest bytes,
// never an external path or a base64 payload. Only this profile's copies are sent.
const fs = require('node:fs/promises')
const path = require('node:path')
const { createHash, randomUUID } = require('node:crypto')
const limit = 5 * 1024 * 1024
const valid = (id) => typeof id === 'string' && /^[a-f0-9]{32}$/.test(id)
const digest = (b) => createHash('sha256').update(b).digest('hex').slice(0, 32)
const unavailable = 'An attached image is unavailable.'
function png(bytes, thumb = false) {
  if (
    !(bytes instanceof Uint8Array) ||
    bytes.byteLength < 33 ||
    bytes.byteLength > (thumb ? 32768 : limit)
  )
    throw Error('Invalid image attachment.')
  const b = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  const w = b.readUInt32BE(16),
    h = b.readUInt32BE(20)
  if (
    b.toString('hex', 0, 16) !== '89504e470d0a1a0a0000000d49484452' ||
    !w ||
    !h ||
    (thumb ? Math.max(w, h) > 72 : w * h > 16000000)
  )
    throw Error('Invalid image attachment.')
  return b
}
function attachments(profile) {
  const dir = path.join(profile, 'chat-images')
  // GTK stores only the originals. Generate a preview on first display, one
  // at a time, rather than decoding the entire imported history at startup.
  let previews = Promise.resolve()
  async function preview(id) {
    const name = file(id, true)
    await directory()
    const stat = await fs.lstat(name).catch((e) => {
      if (e.code !== 'ENOENT') throw e
    })
    if (stat) {
      if (!stat.isFile() || stat.size > 32768) throw Error(unavailable)
      return png(await fs.readFile(name), true)
    }
    await size(file(id), limit)
    const data = png(await fs.readFile(file(id)))
    if (digest(data) !== id) throw Error(unavailable)
    const original = require('electron').nativeImage.createFromBuffer(data)
    if (original.isEmpty()) throw Error(unavailable)
    const { width, height } = original.getSize()
    const ratio = Math.min(1, 72 / Math.max(width, height))
    const thumb = png(
      original
        .resize({
          width: Math.max(1, Math.round(width * ratio)),
          height: Math.max(1, Math.round(height * ratio)),
        })
        .toPNG(),
      true,
    )
    await write(name, thumb)
    return thumb
  }
  const tabs = new Map()
  function grant(tab, ids) {
    const set = tabs.get(tab) || new Set()
    for (const id of ids) if (valid(id)) set.add(id)
    tabs.set(tab, set)
    return set
  }
  function check(tab, files) {
    if (!Array.isArray(files) || files.length > 4) throw Error('Attach at most four images.')
    if (!files.every((id) => valid(id) && tabs.get(tab)?.has(id))) throw Error(unavailable)
  }
  function file(id, thumb = false) {
    return path.join(dir, id + (thumb ? '.thumb.png' : '.png'))
  }
  async function directory() {
    if (!(await fs.lstat(dir)).isDirectory()) throw Error(unavailable)
  }
  async function write(name, data) {
    const tmp = path.join(dir, '.' + randomUUID())
    try {
      await fs.writeFile(tmp, data, { mode: 0o600, flag: 'wx' })
      await fs.rename(tmp, name)
    } finally {
      await fs.rm(tmp, { force: true })
    }
  }
  async function size(name, budget) {
    const stat = await fs.lstat(name).catch(() => null)
    if (!stat?.isFile()) throw Error(unavailable)
    if (stat.size > budget) throw Error('Attached images must total at most 5 MiB.')
    return stat.size
  }
  async function budget(tab, files, count) {
    check(tab, files)
    if (!Number.isInteger(count) || count < 1 || files.length + count > 4)
      throw Error('Attach at most four images.')
    if (files.length) await directory()
    let left = limit
    for (const id of files) left -= await size(file(id), left)
    if (left / count < 65536) throw Error('Attached images must total at most 5 MiB.')
    return Math.floor(left / count)
  }
  return {
    budget,
    check,
    async save(tab, files, bytes, preview) {
      const data = png(bytes),
        thumb = png(preview, true)
      const set = grant(tab, [])
      if (data.length > (await budget(tab, files, 1)))
        throw Error('Attached images must total at most 5 MiB.')
      const id = digest(data)
      await fs.mkdir(dir, { recursive: true, mode: 0o700 })
      await directory()
      await write(file(id), data)
      await write(file(id, true), thumb)
      if (tabs.get(tab) !== set) throw Error('Conversation changed')
      set.add(id)
      return id
    },
    async thumbnail(tab, id) {
      check(tab, [id])
      const next = previews.then(() => {
        check(tab, [id])
        return preview(id)
      })
      previews = next.then(
        () => {},
        () => {},
      )
      const thumb = await next
      check(tab, [id])
      return 'data:image/png;base64,' + thumb.toString('base64')
    },
    async image(tab, id, copy) {
      check(tab, [id])
      await directory()
      await size(file(id), limit)
      const data = png(await fs.readFile(file(id)))
      if (digest(data) !== id) throw Error(unavailable)
      if (!copy) return 'data:image/png;base64,' + data.toString('base64')
      const { clipboard, nativeImage } = require('electron')
      clipboard.writeImage(nativeImage.createFromBuffer(data))
    },
    restore(tab, rows, extras = []) {
      grant(tab, extras)
      for (const row of rows)
        if (row.own && Array.isArray(row.files)) grant(tab, row.files.slice(0, 4))
      return rows
    },
    async resolve(tab, ids, agent) {
      check(tab, ids)
      if (!ids.length) return {}
      await directory()
      const files = [],
        images = []
      let left = limit
      for (const id of ids) {
        const name = file(id)
        left -= await size(name, left)
        const data = png(await fs.readFile(name))
        if (digest(data) !== id) throw Error(unavailable)
        files.push(name)
        if (agent === 'claude') images.push(data.toString('base64'))
      }
      check(tab, ids)
      return { files, images, imageIds: ids }
    },
    clear(id) {
      tabs.delete(id)
    },
    prune(open) {
      for (const id of tabs.keys()) if (!open.has(id)) tabs.delete(id)
    },
  }
}
module.exports = { attachments, valid, png, digest, limit }
