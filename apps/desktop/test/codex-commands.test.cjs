// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { skills, command, goalLine } = require('../codex-commands.cjs')
const { codex } = require('../codex.cjs')
const { menu } = require('../chat-commands.cjs')
test('Codex commands require a complete word and expose only the original review and goal actions', () => {
  const threadId = 't'
  for (const text of ['/review-extra', '/goal/run', 'text /compact', '/Goal', '/goals'])
    assert.equal(command(threadId, text), undefined)
  assert.deepEqual(command(threadId, '  /review')[1].target, { type: 'uncommittedChanges' })
  assert.deepEqual(command(threadId, ' /review  test\nonly ')[1].target, {
    type: 'custom',
    instructions: 'test\nonly',
  })
  const user = { threadId, origin: 'user' }
  for (const [input, method, params] of [
    ['', 'get', { threadId }],
    ['pause', 'set', { ...user, status: 'paused' }],
    ['resume', 'set', { ...user, status: 'active' }],
    ['clear', 'clear', user],
    ['one\ntwo', 'set', { ...user, status: 'active', objective: 'one\ntwo' }],
  ])
    assert.deepEqual(command(threadId, '/goal ' + input), ['thread/goal/' + method, params])
  assert.equal(
    goalLine({ status: 'paused', objective: '검토', tokensUsed: 24, timeUsedSeconds: 62 }),
    'Goal · Paused · 검토 · 24 tokens · 1m 2s',
  )
  assert.equal(menu('/goal ', [], 'Codex').title, '/goal [objective | pause | resume | clear]')
  assert.equal(menu('/goal', [], 'Claude Code').entries.length, 0)
})
test('Only enabled, unique provider skills can bind a path, and paths never reach the menu', () => {
  const list = skills([
    {
      skills: [
        null,
        { name: 'none' },
        ...[
          'side',
          'clear',
          'compact',
          'review',
          'goal',
          'bad/path',
          'test',
          'test',
          'disabled',
        ].map((name, i) => ({ name, path: '/private/' + i, enabled: name !== 'disabled' })),
      ],
    },
  ])
  assert.deepEqual([...list.paths], [['test', '/private/6']])
  assert.equal(JSON.stringify(list.entries).includes('/private'), false)
  assert.equal(
    skills([{ skills: Array.from({ length: 500 }, (_, i) => ({ name: 'n' + i, path: 'ok' })) }])
      .paths.size,
    397,
  )
})
function fixture(t, input, settings = {}) {
  const calls = [],
    events = [],
    results = []
  const rpc = codex({ stdin: { writable: true, write: (s) => calls.push(JSON.parse(s)) } })
  t.after(() => rpc.dispose())
  const result = (value) => rpc.receive({ id: calls.at(-1).id, result: value })
  const notify = (method, params) =>
    rpc.receive({ method, params: { threadId: 'main', ...params } })
  rpc.start(
    { cwd: process.cwd(), input, settings },
    (e) => events.push(e),
    (e) => results.push(e),
  )
  result({})
  result({ data: [{ skills: [{ name: 'demo', path: '/safe' }] }] })
  result({ thread: { id: 'main' } })
  return { rpc, calls, events, results, result, notify }
}
test('Images bypass built-ins and skills appear after image inputs in Plan mode', (t) => {
  const settings = { plan: true, files: ['a.png'] }
  assert.equal(fixture(t, '/goal pause', settings).calls.at(-1).method, 'turn/start')
  const items = fixture(t, '/demo 확인', settings).calls.at(-1).params.input
  assert.match(items[0].text, /^Plan only\.[\s\S]*\$demo 확인$/)
  assert.deepEqual(items.slice(1), [
    { type: 'localImage', path: 'a.png' },
    { type: 'skill', name: 'demo', path: '/safe' },
  ])
})
test('Compact finishes once with or without an initial turn ID', (t) => {
  for (const only of ['thread/compacted', 'turn/completed']) {
    const { notify, result, results, events } = fixture(t, '/compact')
    notify(only, { turnId: 'c', turn: { id: 'c', status: 'completed' } })
    result({})
    notify('turn/completed', { turn: { id: 'c', status: 'completed' } })
    assert.equal(results.length, 1)
    assert.deepEqual(
      events.filter((e) => e.text),
      [{ text: 'Conversation compacted.' }],
    )
  }
})
test('An early review request binds to the review thread for approval and interrupt only', (t) => {
  const { rpc, result, events, calls, notify } = fixture(t, '/review')
  const ask = (threadId) =>
    rpc.receive({
      id: 99,
      method: 'item/commandExecution/requestApproval',
      params: { threadId, turnId: 'r', command: 'git status' },
    })
  ask('review')
  result({ turn: { id: 'r' }, reviewThreadId: 'review' })
  assert.ok(events.at(-1).approval)
  ask('main')
  assert.ok(calls.at(-1).error)
  rpc.interrupt()
  assert.equal(calls.at(-1).params.threadId, 'review')
  notify('turn/completed', { threadId: 'review', turn: { id: 'r', status: 'interrupted' } })
  assert.ok(!events.some((e) => e.checkpoint))
})
test('Image recall is scoped to one live tab, cannot follow changes, and ends with clear', async (t) => {
  const fs = require('node:fs'),
    path = require('node:path')
  const tmp = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-files-'))
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }))
  const a = require('../attachments.cjs').attachments(),
    file = path.join(tmp, 'sample.png'),
    other = path.join(tmp, 'plain.txt')
  fs.writeFileSync(file, 'initial')
  await a.select(1, [file, other])
  await a.check(1, [file, other])
  a.use(1, [file, other])
  await a.check(1, [file])
  await assert.rejects(a.check(1, [other]))
  await assert.rejects(a.check(2, [file]))
  a.use(1, [file], 2)
  await assert.rejects(a.check(1, [file]))
  await a.check(2, [file])
  fs.writeFileSync(file, 'different data')
  await assert.rejects(a.check(2, [file]))
  await a.select(2, [file])
  a.clear(2)
  await assert.rejects(a.check(2, [file]))
})
