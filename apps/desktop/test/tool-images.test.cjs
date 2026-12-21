// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { save, outputPath } = require('../tool-images.cjs')
const { chatDetail, outputImage } = require('../transcript-work.cjs')
const { png } = require('./local-image.cjs')
const picture = { mimeType: 'image/png', data: png.toString('base64') }

function profile(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'chat-outputs-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  return dir
}

test('Image results survive source deletion and reuse one private copy', t => {
  const dir = profile(t)
  const seen = new Set()
  const file = path.join(dir, 'preview (1).png')
  fs.writeFileSync(file, png)
  const body = save(dir, dir, { path: file, alt: '한글\n[차트]' }, seen)
  fs.unlinkSync(file)
  const ref = outputImage(body).path
  assert.equal(chatDetail({ status: 'done', messages: [{ body }] }), '한글 [차트]')
  assert.equal(outputImage(body + '\n\nDone'), undefined)
  assert.deepEqual(fs.readFileSync(outputPath(dir, ref)), png)
  assert.equal(save(dir, dir, picture, seen), undefined)
  assert.equal(outputImage(save(dir, dir, picture, new Set())).path, ref)
  assert.equal(save(dir, dir, picture, new Set(Array.from({ length: 20 }, (_, i) => i))), undefined)
  assert.equal(fs.readdirSync(path.join(dir, 'chat-outputs')).length, 1)
})

test('Invalid media, traversal and symlinks cannot substitute files for chat images', t => {
  const dir = profile(t)
  const cwd = path.join(dir, 'project')
  fs.mkdirSync(cwd)
  fs.writeFileSync(path.join(dir, 'outside.png'), png)
  const seen = new Set()
  for (const image of [
    { path: '../outside.png' }, { path: 'missing.png' }, { path: 'https://example.org/img.png' },
    { ...picture, mimeType: 'image/svg+xml' }, { ...picture, data: picture.data + '!' },
    { ...picture, data: Buffer.from('<svg/>').toString('base64') },
  ]) assert.equal(save(dir, cwd, image, seen), undefined)
  assert.equal(seen.size, 0)
  assert.throws(() => outputPath(dir, 'flowmux-image:../outside.png'), /Invalid/)
  if (process.platform === 'win32') return
  fs.symlinkSync('..', path.join(cwd, 'link'))
  assert.equal(save(dir, cwd, { path: 'link/outside.png' }, seen), undefined)
  const ref = outputImage(save(dir, cwd, picture, seen)).path
  const file = outputPath(dir, ref)
  fs.unlinkSync(file)
  fs.symlinkSync('../outside.png', file)
  assert.throws(() => outputPath(dir, ref), /unavailable/)
})
