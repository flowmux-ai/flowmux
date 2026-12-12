// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { codex, approval } = require('../codex.cjs')
const { chat } = require('../chat.cjs')
const method = 'item/commandExecution/requestApproval'
test('Codex approvals restrict plan, incomplete, oversized and provider-restricted requests', () => {
  const labels = (...args) => approval(...args).choices.map((c) => c[0])
  const command = 'git status'
  assert.deepEqual(labels(method, { command, availableDecisions: ['accept', 'decline'] }), [
    'Allow once',
    'Deny',
  ])
  assert.deepEqual(labels(method, { command, availableDecisions: ['decline'] }), ['Deny'])
  assert.deepEqual(labels(method, { command }, null, true), ['Deny'])
  assert.deepEqual(labels(method, { command: 'x'.repeat(32769) }), ['Deny'])
  assert.deepEqual(labels(method, {}), ['Deny'])
  assert.deepEqual(labels('item/fileChange/requestApproval', {}), ['Deny'])
  const permissions = { network: { enabled: true } }
  const p = approval('item/permissions/requestApproval', { permissions })
  assert.deepEqual(
    p.choices.map((c) => c[1]),
    [
      { scope: 'turn', permissions },
      { scope: 'turn', permissions: {} },
    ],
  )
})
test('Codex resume binds model, effort, image, thread, turn and one-shot response', (t) => {
  const calls = [],
    events = []
  const rpc = codex(
    { stdin: { writable: true, write: (s) => calls.push(JSON.parse(s)) } },
    {
      resume: 'test',
      settings: { model: 'gpt-5', effort: 'high', files: ['a b.png'] },
      input: 'test prompt',
      cwd: process.cwd(),
    },
    (e) => events.push(e),
    assert.fail,
  )
  t.after(() => rpc.dispose())
  rpc.receive({ id: 1, result: {} })
  assert.equal(calls.at(-1).method, 'thread/resume')
  assert.equal(calls.at(-1).params.threadId, 'test')
  rpc.receive({ id: 2, result: { thread: { id: 'test' } } })
  const opts = calls.at(-1).params
  assert.equal(opts.effort, 'high')
  assert.equal(opts.model, 'gpt-5')
  assert.deepEqual(opts.input[1], { type: 'localImage', path: 'a b.png' })
  rpc.receive({ id: 3, result: { turn: { id: 'turn' } } })
  const params = { threadId: 'test', turnId: 'turn', command: 'git status' }
  rpc.receive({ id: 4, method, params: { ...params, turnId: 'old' } })
  assert.ok(calls.at(-1).error)
  rpc.receive({ id: 5, method, params })
  const key = events.at(-1).approval.key
  assert.throws(() => rpc.answer(key, 'accept'))
  assert.throws(() => rpc.answer('old', 'Allow once'))
  rpc.answer(key, 'Allow once')
  assert.deepEqual(calls.at(-1), { id: 5, result: { decision: 'accept' } })
  assert.throws(() => rpc.answer(key, 'Allow once'))
})
test(
  'Codex subprocess queues approvals, rejects stale replies and streams one answer',
  { timeout: 10000 },
  async () => {
    const events = [],
      done = Promise.withResolvers()
    const worker = chat((e) => {
      events.push(e)
      if (e.approval) {
        assert.throws(() => worker.answer('wrong', e.approval.key, 'Deny'))
        if (e.approval.questions) {
          assert.ok(e.approval.questions[1].secret)
          assert.throws(
            () => worker.answer('tab', e.approval.key, 'Answer', ['PowerShell', '  ']),
            /every question/,
          )
          return worker.answer('tab', e.approval.key, 'Answer', ['PowerShell', 'local-only-test'])
        }
        const label = e.approval.title === 'Allow command' ? 'Allow once' : 'Deny'
        worker.answer('tab', e.approval.key, label)
        assert.throws(() => worker.answer('tab', e.approval.key, label))
      }
      if (e.status === 'done' || e.status === 'blocked') done.resolve(e)
    }, require('./chat-fixture.cjs'))
    worker.start('tab', 'codex', process.cwd(), '한글 입력')
    assert.equal((await done.promise).status, 'done')
    assert.equal(events.filter((e) => e.approval).length, 3)
    assert.equal(events.filter((e) => e.text).length, 1)
    assert.ok(events.some((e) => e.delta))
    assert.ok(events.some((e) => e.usage?.output_tokens === 12))
    assert.ok(events.some((e) => e.turn?.answer.includes('한글 입력')))
    assert.equal(worker.busy('tab'), false)
  },
)
