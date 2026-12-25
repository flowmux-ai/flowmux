// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs'),
  path = require('node:path')
const { attachments } = require('../attachments.cjs')
const { profile } = require('../profile.cjs')
const { png } = require('./local-image.cjs')
function folder(t) {
  const root = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-files-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  return root
}
test('Image-only drafts survive restart and a bad image list cannot grant access', async (t) => {
  const dir = folder(t)
  const images = attachments(dir)
  const id = await images.save('a', [], png, png)
  images.check('a', [id])
  assert.throws(() => images.check('b', [id]), /unavailable/)
  const p = profile(dir, true, {})
  const draft = { draft: '', draftFiles: [id], pending: [] }
  p.saveDraft('a', draft)
  p.saveDraft('b', {
    draft: 'keep text',
    draftFiles: ['../outside'],
    pending: ['queued'],
    pendingFiles: [Array(5).fill(id)],
  })
  p.finish({ isDestroyed: () => true })
  const tabs = new Map(['a', 'b'].map((key) => [key, { kind: { type: 'chat' } }]))
  const reopened = profile(dir, true, {})
  assert.deepEqual(reopened.recover(tabs), [
    { chat: 'a', recovery: draft },
    { chat: 'b', recovery: { draft: 'keep text', pending: ['queued'] } },
  ])
  reopened.saveDraft('a', { draft: '', pending: [] })
  assert.equal(reopened.recover(tabs).length, 1)
  reopened.finish({ isDestroyed: () => true })
})

test('Image recall is scoped to the live tab or its restored transcript, never an external path', async (t) => {
  const dir = folder(t)
  const a = attachments(dir)
  const id = await a.save(1, [], png, png)
  assert.match(id, /^[a-f0-9]{32}$/)
  assert.equal(await a.save(1, [], png, png), id)
  assert.equal(fs.readdirSync(path.join(dir, 'chat-images')).length, 2)
  const { files } = await a.resolve(1, [id], 'codex')
  assert.equal(files[0], path.join(dir, 'chat-images', id + '.png'))
  assert.equal((await a.resolve(1, [id], 'claude')).images[0], png.toString('base64'))
  await assert.rejects(a.resolve(2, [id]))
  await assert.rejects(a.thumbnail(2, id))
  a.restore(2, [{ own: true, files: [files[0], '../outside'] }])
  await assert.rejects(a.resolve(2, [files[0]]))
  a.clear(1)
  await assert.rejects(a.resolve(1, [id]))
  const p = profile(dir, true, {})
  p.remember(
    { surface: 'tab', sessionId: 'parent', provider: 'codex' },
    {
      prompt: '',
      files,
      imageIds: [id],
      answer: 'OK',
      checkpoint: 'turn',
      steers: [{ prompt: 'next', after: 0, imageIds: [id] }],
    },
  )
  const read = profile(dir, true, {}).transcript('parent', 'turn')
  assert.deepEqual(
    read.map((r) => r.files),
    [[id], [id], undefined],
  )
  assert.ok(!JSON.stringify(read).includes('png'))
  const b = attachments(dir)
  b.restore(3, read)
  assert.equal((await b.resolve(3, [id])).files[0], files[0])
  fs.writeFileSync(files[0], Buffer.concat([png, Buffer.from('modified')]))
  await assert.rejects(b.resolve(3, [id]), /unavailable/)
})
test('Image store checks type, dimensions, batch and byte limits, and refuses symlinks', async (t) => {
  const dir = folder(t),
    a = attachments(dir)
  await assert.rejects(a.save(1, [], Buffer.alloc(110), png))
  const huge = Buffer.from(png)
  huge.writeUInt32BE(20000000, 16)
  await assert.rejects(a.save(1, [], huge, png))
  await assert.rejects(a.budget(1, [], 5), /four/)
  assert.equal(await a.budget(1, [], 4), (5 * 1024 * 1024) / 4)
  const data = Buffer.alloc(3 * 1024 * 1024)
  png.copy(data)
  const id = await a.save(1, [], data, png)
  await assert.rejects(a.save(1, [id], data, png), /5 MiB/)
  await assert.rejects(a.resolve(1, [id, id]), /5 MiB/)
  await assert.rejects(a.resolve(1, Array(5).fill(id)), /four/)
  if (process.platform !== 'win32') {
    const file = path.join(dir, 'chat-images', id + '.png')
    fs.renameSync(file, file + '.old')
    fs.symlinkSync(file + '.old', file)
    await assert.rejects(a.resolve(1, [id]), /unavailable/)
  }
  a.prune(new Map())
  await assert.rejects(a.resolve(1, [id]))
})
test('An oversized answer is archived intact without dropping the saved conversation', (t) => {
  const dir = folder(t)
  const p = profile(dir, true, {})
  const session = { surface: 'tab', sessionId: 'big', provider: 'codex' }
  p.remember(session, { prompt: 'first', answer: 'kept', checkpoint: 'one', steers: [] })
  p.remember(session, { prompt: 'second', answer: 'x'.repeat(513 * 1024), checkpoint: 'two', steers: [] })
  const rows = profile(dir, true, {}).transcript('big')
  assert.deepEqual(
    rows.map((row) => row.body.slice(0, 6)),
    ['first', 'kept', 'second', 'xxxxxx'],
  )
  assert.equal(rows[3].body, 'x'.repeat(513 * 1024))
})
test('Earlier turns survive a cold restart and a fork across the snapshot boundary', (t) => {
  const dir = folder(t)
  const p = profile(dir, true, {})
  const session = { sessionId: 'history', provider: 'codex' }
  for (let i = 1; i <= 130; i++)
    p.remember(session, { prompt: String(i), answer: 'ok', checkpoint: 'cp' + i })
  const cold = profile(dir, true, {})
  assert.equal(cold.transcript('history').length, 260)
  assert.equal(cold.chatSummaries()[0].title, '1')
  const fork = cold.transcript('history', 'cp101')
  cold.remember({ ...session, sessionId: 'child', parentId: 'history' }, null, fork)
  assert.equal(cold.transcript('child').length, 202)
  assert.equal(cold.transcript('child')[0].body, '1')
})
test("A long prompt is saved whole so a retry after restart resends the user's own text", (t) => {
  const dir = folder(t)
  const p = profile(dir, true, {})
  const session = { surface: 'tab', sessionId: 'long', provider: 'codex' }
  const prompt = '가'.repeat(100000)
  p.remember(session, { prompt, answer: 'done', checkpoint: 'one', steers: [] })
  const rows = profile(dir, true, {}).transcript('long')
  assert.equal(rows[0].body, prompt)
  assert.equal(require('../composer.cjs').retryMessage(rows, 1).prompt, prompt)
})
test('A long steered turn keeps one answer between steers', (t) => {
  const p = profile(folder(t), true, {})
  const session = { surface: 'tab', sessionId: 'long', provider: 'codex' }
  const parts = Array.from({ length: 220 }, (_, i) => 'part ' + i)
  const stats = { elapsed: 1 }
  p.remember(session, { prompt: 'first', parts, steers: [{ after: 2, prompt: 'more' }], stats, checkpoint: 'one' })
  const rows = p.transcript('long')
  assert.deepEqual(rows.map((row) => row.own ? row.body : row.body.split('\n\n').length), ['first', 2, 'more', 218])
  assert.deepEqual(rows.map((row) => row.stats), [undefined, undefined, undefined, stats])
})
test('History trims whole exchanges and preserves a prompt expanded by JSON escaping', (t) => {
  const dir = folder(t)
  const p = profile(dir, true, {})
  const session = { sessionId: 'escaped', provider: 'codex' }
  const prompt = '\x01'.repeat(128 * 1024)
  p.remember(session, { prompt, answer: 'done', checkpoint: 'one' })
  assert.ok(profile(dir, true, {}).transcript('escaped')[0].body === prompt)
  p.remember(session, { prompt: 'next', answer: 'ok', checkpoint: 'two' })
  assert.deepEqual(p.transcript('escaped').map((m) => m.body), [prompt, 'done', 'next', 'ok'])
  assert.throws(
    () => p.remember(session, { prompt, parts: [prompt, prompt], steers: [{ after: 1, prompt: 'more' }], checkpoint: 'three' }),
    /too large to save/,
  )
  assert.deepEqual(p.transcript('escaped').map((m) => m.body), [prompt, 'done', 'next', 'ok'])
})
