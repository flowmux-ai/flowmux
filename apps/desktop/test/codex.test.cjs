// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { codex, approval } = require('../codex.cjs')
const { chat } = require('../chat.cjs')
const method = 'item/commandExecution/requestApproval'
test('Codex approvals restrict plan, incomplete and provider-restricted requests', () => {
  const labels = (...args) => approval(...args).choices.map((c) => c[0])
  const command = 'git status'
  assert.deepEqual(labels(method, { command, availableDecisions: ['accept', 'decline'] }), [
    'Allow once',
    'Deny',
  ])
  assert.deepEqual(labels(method, { command, availableDecisions: ['decline'] }), ['Deny'])
  assert.deepEqual(labels(method, { command }, null, true), ['Deny'])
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
test('Only active Codex retries change the display and streaming clears the notice', (t) => {
  const events = []
  const rpc = codex({ stdin: { writable: true, write() {} } })
  t.after(() => rpc.dispose())
  rpc.start({ settings: {}, input: 'test', cwd: process.cwd() }, (e) => events.push(e), assert.fail)
  rpc.receive({ id: 1, result: {} })
  rpc.receive({ id: 2, result: {} })
  rpc.receive({ id: 3, result: { thread: { id: 'test' } } })
  const params = { threadId: 'test', turnId: 'turn', willRetry: true }
  const error = { message: 'private endpoint', codexErrorInfo: { responseStreamDisconnected: {} } }
  rpc.receive({ method: 'error', params: { ...params, error } })
  rpc.receive({ id: 4, result: { turn: { id: 'turn' } } })
  assert.deepEqual(events.at(-1), { retry: 'reconnecting' })
  events.length = 0
  rpc.receive({ method: 'error', params: { ...params, error } })
  rpc.receive({ method: 'error', params: { ...params, turnId: 'old' } })
  rpc.receive({ method: 'error', params: { ...params, willRetry: false } })
  rpc.receive({ method: 'item/agentMessage/delta', params: { ...params, turnId: 'old', delta: 'stale' } })
  assert.deepEqual(events, [])
  rpc.receive({ method: 'item/agentMessage/delta', params: { ...params, delta: 'back' } })
  assert.deepEqual(events, [{ retry: null }, { delta: 'back' }])
  rpc.receive({ method: 'error', params: { ...params, error: { codexErrorInfo: 'serverOverloaded' } } })
  assert.deepEqual(events.at(-1), { retry: 'retrying' })
})
test('Codex resume binds model, effort, image, thread, turn and one-shot response', (t) => {
  const calls = [],
    events = []
  const rpc = codex({ stdin: { writable: true, write: (s) => calls.push(JSON.parse(s)) } })
  rpc.start(
    {
      resume: 'test',
      settings: { model: 'gpt-5', effort: 'high', speed: 'priority', files: ['a b.png'] },
      input: 'test prompt',
      cwd: process.cwd(),
    },
    (e) => events.push(e),
    assert.fail,
  )
  t.after(() => rpc.dispose())
  rpc.receive({ id: 1, result: {} })
  assert.equal(calls.at(-1).method, 'skills/list')
  rpc.receive({ id: 2, error: { message: 'unsupported' } })
  assert.equal(calls.at(-1).method, 'thread/resume')
  assert.equal(calls.at(-1).params.threadId, 'test')
  rpc.receive({ id: 3, result: { thread: { id: 'test' } } })
  const opts = calls.at(-1).params
  assert.equal(opts.effort, 'high')
  assert.equal(opts.model, 'gpt-5')
  // The chosen speed goes with the turn as Codex's service tier.
  assert.equal(opts.serviceTier, 'priority')
  assert.deepEqual(opts.input[1], { type: 'localImage', path: 'a b.png' })
  rpc.receive({ id: 4, result: { turn: { id: 'turn' } } })
  const params = { threadId: 'test', turnId: 'turn', command: 'git status' }
  const picture = { type: 'image', mimeType: 'image/png', data: 'fixture' }
  const item = { type: 'mcpToolCall', id: 'shot', tool: 'capture', result: { content: [picture] } }
  const complete = (item, turnId = 'turn') =>
    rpc.receive({ method: 'item/completed', params: { ...params, turnId, item } })
  complete(item, 'old')
  complete({ ...item, status: 'failed' })
  complete({ type: 'imageGeneration', status: 'cancelled', savedPath: 'partial.png' })
  complete(item)
  assert.deepEqual(events.filter(e => e.image), [
    { image: { mimeType: 'image/png', data: 'fixture', alt: 'capture' } },
  ])
  rpc.receive({ id: 4, method, params: { ...params, turnId: 'old' } })
  assert.ok(calls.at(-1).error)
  rpc.receive({ id: 5, method, params })
  const key = events.at(-1).approval.key
  assert.throws(() => rpc.answer(key, 'accept'))
  assert.throws(() => rpc.answer('old', 'Allow once'))
  rpc.answer(key, 'Allow once')
  assert.deepEqual(calls.at(-1), { id: 5, result: { decision: 'accept' } })
  assert.throws(() => rpc.answer(key, 'Allow once'))
  for (let id = 100; id <= 228; id++) rpc.receive({ id, method, params })
  assert.equal(calls.at(-1).id, 228)
  assert.match(calls.at(-1).error.message, /Too many requests/)
})
test(
  'Codex subprocess queues approvals, rejects stale replies and streams one answer',
  { timeout: 10000 },
  async (t) => {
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
    t.after(() => worker.prune(new Set()))
    worker.start('tab', 'codex', process.cwd(), '한글 입력')
    assert.equal((await done.promise).status, 'done')
    assert.equal(events.filter((e) => e.approval).length, 3)
    assert.equal(events.filter((e) => e.text).length, 1)
    assert.ok(events.some((e) => e.delta))
    assert.ok(events.some((e) => e.usage?.output_tokens === 12))
    assert.ok(events.some((e) => e.turn?.answer.includes('한글 입력')))
    const saved = events.find((e) => e.turn).turn.receipts
    assert.deepEqual(
      saved.map((r) => r.label),
      ['Allow once', 'Deny', 'Answer'],
    )
    assert.deepEqual(
      saved[2].questions.map((q) => q.answer),
      ['PowerShell', '••••••'],
    )
    assert.doesNotMatch(JSON.stringify(saved), /local-only-test|Get-Location|"key"|decision/)
    assert.equal(worker.busy('tab'), false)
  },
)
// The provider owns the grant. Its child process is the only place where
// the fixture remembers it. Replaying an approval is a test failure.
function conversation(t, readOptions) {
  const children = [],
    messages = []
  let pending
  const cli = chat(
    (e) => {
      messages.push(e)
      if (pending?.when(e)) {
        pending.resolve(e)
        pending = null
      }
    },
    (name, args, opts) => {
      const child = require('./chat-fixture.cjs')(name, args, opts)
      const closed = new Promise((resolve) => child.once('close', resolve))
      children.push({ child, closed, instance: opts.env.FLOWMUX_CHAT_INSTANCE })
      return child
    },
    readOptions,
  )
  t.after(async () => {
    cli.prune(new Set())
    await Promise.all(children.map((c) => c.closed))
  })
  const until = (when, act) => {
    assert.ok(!pending)
    const { resolve, promise } = Promise.withResolvers()
    pending = { when, resolve }
    act()
    return promise
  }
  const start = (prompt, resume, settings, tab = 'tab') =>
    cli.start(tab, 'codex', process.cwd(), prompt, resume, settings)
  const approval = (act) => until((e) => e.approval, act).then((e) => e.approval)
  const finished = (act) => until((e) => ['done', 'idle', 'blocked'].includes(e.status), act)
  const answer = (q, label, answers) => cli.answer('tab', q.key, label, answers)
  async function grant(label) {
    const command = await approval(() => start('한글 입력'))
    const file = await approval(() => answer(command, label))
    const question = await approval(() => answer(file, 'Deny'))
    const reply = await finished(() =>
      answer(question, 'Answer', ['PowerShell', 'local-only-test']),
    )
    assert.equal(reply.status, 'done')
    return command
  }
  async function later(settings, tab, resume = 'test-session') {
    const before = messages.length
    const result = await finished(() => start('Later message', resume, settings, tab))
    assert.equal(result.status, 'done', result.error)
    const turns = messages.slice(before).filter((e) => e.turn)
    assert.equal(turns.length, 1)
    assert.equal(turns[0].turn.checkpoint, 'later')
    return turns[0].turn.answer
  }
  return { cli, children, messages, approval, finished, start, answer, grant, later }
}
test('Only the live Codex process can claim its confirmed thread', { timeout: 10000 }, async (t) => {
  const { cli, children, later } = conversation(t)
  const settings = { cliContext: { surface: 'tab', socket: 'test' } }
  const matches = (index) => cli.matches('tab', children[index].instance, 'codex', 'test-session')
  const first = later(settings)
  assert.equal(matches(0), false)
  await first
  assert.equal(matches(0), true)
  await later({ ...settings, plan: true })
  assert.equal(matches(0), false)
  assert.equal(matches(1), true)
  cli.detach('tab')
  assert.equal(matches(1), false)
})
test(
  'Chat permissions apply to selected agents, including existing requests, without a session grant',
  { timeout: 15000 },
  async (t) => {
    const options = { chat_auto_allow: true, chat_auto_allow_agents: ['Claude'] }
    const { cli, messages, approval, finished, start, answer, later } = conversation(
      t,
      () => options,
    )
    const first = await approval(() => start('한글 입력'))
    assert.equal(first.title, 'Allow command')
    assert.ok(!Object.hasOwn(first, 'once'))
    options.chat_auto_allow_agents = ['Codex']
    const q = await approval(() => cli.refreshPermissions())
    cli.refreshPermissions()
    assert.throws(() => answer(first, 'Allow once'))
    assert.ok(q.questions)
    assert.equal(
      messages.filter((m) => m.activity?.includes('Automatically allowed once')).length,
      2,
    )
    assert.equal(
      (await finished(() => answer(q, 'Answer', ['PowerShell', 'local-only-test']))).status,
      'done',
    )
    assert.equal(await later(), 'Later response')
    options.chat_auto_allow = false
    await approval(() => start('Wait for Stop', 'test-session'))
    await finished(() => {
      cli.stop('tab')
      options.chat_auto_allow = true
      cli.refreshPermissions()
    })
    assert.equal(
      messages.filter((m) => m.activity?.includes('Automatically allowed once')).length,
      2,
    )
  },
)
test(
  'Session grant stays with the live process through an interrupted turn, not a plan or another tab',
  { timeout: 12000 },
  async (t) => {
    const { cli, children, messages, approval, finished, start, answer, grant, later } =
      conversation(t)
    const stale = await grant('Allow for this session')
    assert.equal(await later(), 'Later response · Session approval retained')
    const wait = await approval(() => start('Wait for Stop', 'test-session'))
    assert.throws(() => answer(stale, 'Allow for this session'))
    assert.throws(() => cli.detach('tab'))
    assert.throws(() => start('Later message', 'test-session'))
    assert.equal((await finished(() => cli.stop('tab'))).status, 'idle')
    assert.throws(() => answer(wait, 'Allow once'))
    assert.equal(
      await later({ effort: 'medium' }),
      'Later response · Session approval retained · Interrupted',
    )
    assert.equal(children.length, 1)
    assert.equal(messages.filter((e) => e.turn).length, 3)
    assert.equal(await later({}, 'other'), 'Later response')
    assert.equal(children.length, 2)
    cli.prune(new Set(['tab']))
    await children[1].closed
    assert.equal(children[0].child.exitCode, null)
    assert.equal(await later({ plan: true }), 'Later response')
    await children[0].closed
    assert.equal(children.length, 3)
    cli.detach('tab')
    await children[2].closed
    assert.equal(await later({ plan: true }), 'Later response')
    assert.equal(children.length, 4)
  },
)
test(
  'Allow once expires even when the next submission reuses the same process',
  { timeout: 10000 },
  async (t) => {
    const { children, grant, later } = conversation(t)
    await grant('Allow once')
    assert.equal(await later(), 'Later response')
    assert.equal(children.length, 1)
  },
)
test(
  'An app-server exit blocks only its active turn and never automatically replays it',
  { timeout: 10000 },
  async (t) => {
    const { children, messages, grant, later, start, finished } = conversation(t)
    await grant('Allow for this session')
    assert.equal(
      (await finished(() => start('Exit during request', 'test-session'))).status,
      'blocked',
    )
    await children[0].closed
    assert.equal(children.length, 1)
    assert.equal(await later(), 'Later response')
    assert.equal(children.length, 2)
    assert.equal(messages.filter((e) => e.turn).length, 2)
  },
)
test(
  'Starting new and closing an active tab both retire the old process',
  { timeout: 10000 },
  async (t) => {
    const { cli, children, messages, grant, later, start, approval } = conversation(t)
    await grant('Allow for this session')
    assert.equal(await later({}, 'tab', null), 'Later response')
    await children[0].closed
    const request = await approval(() => start('Wait for Stop', 'test-session'))
    const size = messages.length
    cli.prune(new Set())
    await children[1].closed
    assert.deepEqual(messages.slice(size), [{ chatConnection: 'tab', connected: false }])
    assert.throws(() => cli.answer('tab', request.key, 'Allow once'))
    assert.equal(cli.busy('tab'), false)
  },
)
test(
  'Steer binds to the live turn, waits for a late reply and records only confirmed input',
  { timeout: 10000 },
  async (t) => {
    const { cli, children, messages, approval, finished, start } = conversation(t)
    await approval(() => start('Wait for Stop'))
    const key = messages.find((e) => e.steerKey).steerKey
    const send = (prompt, options) => cli.steer('tab', key, { prompt, ...options })
    assert.throws(() => cli.steer('tab', 'stale', { prompt: 'hello' }))
    for (const options of [{ model: 'another' }, { effort: 'high' }, { plan: true }])
      assert.throws(() => send('hello', options))
    assert.throws(() => send('/compact'))
    assert.throws(() => send('x'.repeat(128 * 1024 + 1)))
    assert.equal((await send('reject steer')).status, 'rejected')
    assert.equal((await send('/tmp/app.log')).status, 'accepted')
    let ticket
    const end = finished(() => {
      ticket = send('late acknowledgement')
    })
    assert.throws(() => send('second request'))
    assert.equal((await ticket).status, 'accepted')
    assert.equal((await end).status, 'done')
    const { turn } = messages.find((e) => e.turn)
    assert.deepEqual(turn.steers.map(({ at, ...steer }) => (assert.ok(at > 0), steer)), [
      { after: 0, prompt: '/tmp/app.log' },
      { after: 0, prompt: 'late acknowledgement' },
    ])
    assert.deepEqual(turn.parts, ['Final response'])
    await approval(() => start('Wait for Stop', 'test-session'))
    assert.throws(() => send('old turn key'))
    const current = messages.findLast((e) => e.steerKey).steerKey
    const extra = cli.steer('tab', current, { prompt: 'before interruption' })
    const stopped = finished(() => cli.stop('tab'))
    assert.equal((await extra).status, 'accepted')
    assert.equal((await stopped).status, 'idle')
    assert.equal(children.length, 1)
    assert.equal(messages.filter((e) => e.turn).length, 1)
  },
)
test(
  'Disconnect during Steer returns an unknown outcome with no retry',
  { timeout: 10000 },
  async (t) => {
    const { cli, children, messages, approval, finished, start } = conversation(t)
    await approval(() => start('Wait for Stop'))
    const key = messages.find((e) => e.steerKey).steerKey
    let ticket
    const end = finished(() => {
      ticket = cli.steer('tab', key, { prompt: 'drop connection' })
    })
    assert.equal((await ticket).status, 'unknown')
    assert.equal((await end).status, 'blocked')
    assert.equal(children.length, 1)
    assert.ok(!messages.some((e) => e.turn))
    assert.equal(cli.busy('tab'), false)
  },
)
test('A subagent asks for approval through its parent turn', (t) => {
  const sent = [], events = []
  const rpc = codex({ stdin: { writable: true, write: (s) => sent.push(JSON.parse(s)) } })
  t.after(() => rpc.dispose())
  rpc.start({ settings: {}, input: 'test', cwd: process.cwd(), autoAllow: () => false },
    (e) => events.push(e), assert.fail)
  for (const [id, result] of [[1, {}], [2, {}], [3, { thread: { id: 'main' } }], [4, { turn: { id: 'turn' } }]])
    rpc.receive({ id, result })
  const started = (threadId, turnId, item) => rpc.receive({ method: 'item/started', params: { threadId, turnId, item } })
  const ask = (id, threadId, turnId, itemId) =>
    rpc.receive({ id, method: 'item/fileChange/requestApproval', params: { threadId, turnId, itemId } })
  // Item shapes as in GTK's recorded Codex 0.172 frames.
  started('main', 'turn', { type: 'subAgentActivity', id: 'a', kind: 'started', agentThreadId: 'child' })
  started('child', 'c1', { type: 'subAgentActivity', id: 'b', kind: 'started', agentThreadId: 'grandchild' })
  events.length = 0
  started('child', 'c1', { type: 'fileChange', id: 'edit', changes: [{ path: 'a.txt', diff: '+child line' }] })
  assert.deepEqual(events, [])
  ask(7, 'child', 'c1', 'edit')
  const { approval: card } = events.findLast((e) => e.approval)
  assert.match(JSON.stringify(card), /child line/)
  rpc.answer(card.key, 'Allow once')
  assert.deepEqual(sent.at(-1), { id: 7, result: { decision: 'accept' } })
  ask(8, 'grandchild', 'g1', 'none')
  assert.ok(events.findLast((e) => e.approval))
  ask(9, 'stranger', 'c1', 'edit')
  assert.equal(sent.at(-1).error.code, -32602)
  rpc.receive({ method: 'serverRequest/resolved', params: { threadId: 'grandchild', requestId: 8 } })
  assert.equal(events.at(-1).approval, null)
})
test('A subagent that outlives its parent turn still gets its approval answered', () => {
  const sent = [], turns = []
  const turn = (name) => {
    const t = { name, events: [], ends: [] }
    turns.push(t)
    return [(e) => t.events.push(e), (e) => t.ends.push(e)]
  }
  const settings = { settings: {}, input: 'test', cwd: process.cwd(), autoAllow: () => false }
  const rpc = codex({ stdin: { writable: true, write: (s) => sent.push(JSON.parse(s)) } }, (name) => {
    const [emit, finish] = turn(name)
    return { context: settings, emit, finish }
  })
  rpc.start(settings, ...turn('test'))
  for (const [id, result] of [[1, {}], [2, {}], [3, { thread: { id: 'main' } }], [4, { turn: { id: 'turn' } }]])
    rpc.receive({ id, result })
  const started = (threadId, turnId, item) => rpc.receive({ method: 'item/started', params: { threadId, turnId, item } })
  started('main', 'turn', { type: 'subAgentActivity', id: 'a', kind: 'started', agentThreadId: 'child' })
  rpc.receive({ method: 'turn/completed', params: { threadId: 'main', turn: { id: 'turn', status: 'completed' } } })
  assert.deepEqual(turns[0].ends, [null])
  started('child', 'c1', { type: 'fileChange', id: 'edit', changes: [{ path: 'a.txt', diff: '+child line' }] })
  const ask = (id, threadId = 'child') =>
    rpc.receive({ id, method: 'item/fileChange/requestApproval', params: { threadId, turnId: 'c1', itemId: 'edit' } })
  ask(7)
  assert.equal(turns[1].name, 'Codex agent needs your answer')
  const { approval: card } = turns[1].events.findLast((e) => e.approval)
  assert.match(card.detail, /child line/)
  rpc.answer(card.key, 'Allow once')
  assert.deepEqual(sent.at(-1), { id: 7, result: { decision: 'accept' } })
  assert.equal(turns[1].ends.length, 1)
  // Stopping that turn refuses the request.
  ask(8)
  rpc.interrupt()
  assert.deepEqual(sent.at(-1), { id: 8, result: { decision: 'decline' } })
  assert.equal(turns[2].ends.length, 1)
  ask(9, 'stranger')
  assert.equal(sent.at(-1).error.code, -32602)
  assert.equal(turns.length, 3)
})
