// SPDX-License-Identifier: GPL-3.0-or-later
// Snapshot provider results before the next event can remove the source file.
// Only the short content ID goes into the transcript, never a provider path.
const fs = require('node:fs')
const path = require('node:path')
const { digest } = require('./attachments.cjs')
const limit = 32 * 1024 * 1024
const formats = new Set(['png', 'jpg', 'gif', 'webp', 'bmp'])

function imageBytes(cwd, image) {
  if (typeof image.path === 'string') {
    // Only native image events supply paths. Codex also uses absolute paths
    // outside the project for generated images and temporary screenshots.
    if (/^[\\/]{2}/.test(image.path) || image.path.split(/[\\/]/).some(p => p === '..' || p.toLowerCase() === '.git')) return
    const file = path.resolve(cwd, image.path)
    if (!/\.(png|jpe?g|gif|webp|bmp)$/i.test(file)) return
    if (!path.isAbsolute(image.path)) {
      const rel = path.relative(fs.realpathSync(cwd), fs.realpathSync(file))
      if (path.isAbsolute(rel) || rel.split(path.sep).some(p => p === '..' || p.toLowerCase() === '.git')) return
    }
    if (!fs.lstatSync(file).isFile()) return
    const fd = fs.openSync(file, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW | fs.constants.O_NONBLOCK)
    try {
      const stat = fs.fstatSync(fd)
      if (!stat.isFile() || !stat.size || stat.size > limit) return
      const bytes = Buffer.allocUnsafe(stat.size)
      for (let offset = 0; offset < bytes.length;) {
        const read = fs.readSync(fd, bytes, offset, bytes.length - offset)
        if (!read) return
        offset += read
      }
      return bytes
    } finally {
      fs.closeSync(fd)
    }
  }
  if (typeof image.data !== 'string' || image.data.length > Math.ceil(limit / 3) * 4 ||
      !/^image\/(png|jpe?g|gif|webp|bmp)(;|$)/i.test(image.mimeType)) return
  const data = image.data.trim()
  if (!/^[A-Za-z0-9+/]+={0,2}$/.test(data) || data.length % 4 === 1) return
  const bytes = Buffer.from(data, 'base64')
  if (bytes.length <= limit) return bytes
}

function save(profile, cwd, image, seen) {
  if (!profile || seen.size >= 20) return
  try {
    const bytes = imageBytes(cwd, image)
    if (!bytes?.length) return
    const { type, width, height } = require('./dist/image-size.cjs').imageSize(bytes)
    if (!formats.has(type) || !width || !height || width * height > 16777216) return
    const name = digest(bytes) + '.' + type
    if (seen.has(name)) return
    const dir = path.join(profile, 'chat-outputs')
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 })
    if (!fs.lstatSync(dir).isDirectory()) return
    const file = path.join(dir, name)
    if (!fs.existsSync(file)) require('./profile.cjs').writePrivate(file, bytes)
    if (!fs.lstatSync(file).isFile()) return
    seen.add(name)
    const alt = String(image.alt || path.basename(image.path || '') || 'Image')
      .slice(0, 160).toWellFormed().replace(/\p{Cc}/gu, ' ').replace(/[\\[\]]/g, '\\$&')
    return '![' + alt + '](flowmux-image:' + name + ')'
  } catch {
    // Missing or invalid media must not interrupt the rest of the response.
  }
}

function outputPath(profile, reference) {
  const name = /^flowmux-image:([a-f0-9]{32}\.(?:png|jpg|gif|webp|bmp))$/.exec(reference)?.[1]
  if (!name) throw Error('Invalid image reference.')
  const dir = path.join(profile, 'chat-outputs')
  const file = path.join(dir, name)
  if (!fs.lstatSync(dir).isDirectory() || !fs.lstatSync(file).isFile()) throw Error('Image unavailable.')
  return file
}
module.exports = { save, outputPath }
