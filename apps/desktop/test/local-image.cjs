// SPDX-License-Identifier: GPL-3.0-or-later
// Small deterministic opaque PNG for the two isolated provider tests.
const { deflateSync, crc32 } = require('node:zlib')
function chunk(name, b) {
  const buf = Buffer.alloc(12 + b.length)
  buf.writeUInt32BE(b.length)
  buf.write(name, 4)
  b.copy(buf, 8)
  buf.writeUInt32BE(crc32(buf.subarray(4, -4)), 8 + b.length)
  return buf
}
const header = Buffer.alloc(13)
header.writeUInt32BE(64)
header.writeUInt32BE(64, 4)
header[8] = 8
header[9] = 2
const pixels = Buffer.alloc(64 * 193, 100)
for (let i = 0; i < pixels.length; i += 193) pixels[i] = 0
const png = Buffer.concat([
  Buffer.from('89504e470d0a1a0a', 'hex'),
  chunk('IHDR', header),
  chunk('IDAT', deflateSync(pixels)),
  chunk('IEND', Buffer.alloc(0)),
])
async function imageInput(dir, agent) {
  const store = require('../attachments.cjs').attachments(dir)
  const id = await store.save('tab', [], png, png)
  return store.resolve('tab', [id], agent)
}
module.exports = { png, imageInput }
