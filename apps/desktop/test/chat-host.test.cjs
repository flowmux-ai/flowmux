// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { chatHost } = require('../chat-host.cjs')

test('Reconnect keeps a pending automatic Codex goal turn', {
  skip: process.platform === 'win32', timeout: 15000,
}, async (t) => {
  const cwd = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-goal-'))
  const ready = Promise.withResolvers()
  let host = chatHost(cwd, e => {
    if (e.approval) ready.resolve(e.approval)
    if (e.error) ready.reject(Error(e.error))
  }, () => ({}), true)
  t.after(() => {
    host.close(false)
    fs.rmSync(cwd, { recursive: true, force: true })
  })
  await host.start('tab', 'codex', cwd, '/goal Reconnect', null, {})
  const approval = await ready.promise
  host.close(true)
  const events = []
  host = chatHost(cwd, e => events.push(e), () => ({}), true)
  await host.restore([['tab', { kind: { type: 'chat', agent: 'codex', cwd } }]])
  assert.equal(host.busy('tab'), true)
  const restored = events.find(e => e.reattached)
  assert.equal(restored.reattached.sessionId, 'test-session')
  assert.equal(restored.reattached.prompt.automatic, true)
  assert.match(restored.reattached.prompt.body, /Reconnect/)
  assert.equal(restored.reattached.prompt.work[0].id, 'scan')
  assert.equal(restored.reattached.prompt.work[0].running, true)
  assert.deepEqual(restored.approval, approval)
  await host.stop('tab')
})
