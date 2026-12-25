// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const { codexWork, commandStream, claudeWork } = require('../work.cjs')
const { chatDetail, summary, updateWork, finishWork, matchesWork } = require('../transcript-work.cjs')
const command = { id: 'run', type: 'commandExecution', command: 'npm test' }
test('Agents show live tool titles, never drafts, tool output or a previous turn', () => {
  const chat = { status: 'working', messages: [{ own: true, body: 'private' }] }
  updateWork(chat, codexWork({ ...command, aggregatedOutput: 'secret' }, true))
  chat.messages.push({ own: true, steered: true, body: 'private' })
  assert.equal(chatDetail(chat), 'Command · npm test')
  finishWork(chat, 'done')
  chat.status = 'done'
  assert.equal(chatDetail(chat), undefined)
  chat.messages.push({ body: 'Tests\npassed' })
  assert.equal(chatDetail(chat), 'Tests passed')
  chat.messages.push({ own: true, body: 'new request' })
  chat.status = 'working'
  assert.equal(chatDetail(chat), undefined)
})
test('Codex groups reads, commands, edits, agents and calls in GTK order', () => {
  const rows = [
    codexWork(
      {
        id: 'a',
        type: 'mcpToolCall',
        tool: 'lint',
        arguments: { secret: 'hidden' },
        result: {
          isError: true,
          content: [
            { type: 'image', data: 'hidden' },
            { type: 'text', text: 'missing' },
          ],
        },
      },
      false,
    ),
    codexWork(
      { id: 'b', type: 'collabAgentToolCall', tool: 'spawnAgent', prompt: 'Check files\nNow' },
      false,
    ),
    codexWork({ id: 'c', type: 'fileChange', changes: [{ path: 'foo', diff: '+ bar' }] }, false),
    codexWork({ ...command, commandActions: [{ type: 'read' }, { type: 'search' }] }, false),
    codexWork(
      { ...command, commandActions: [{ type: 'read' }, { type: 'unknown' }], exitCode: 1 },
      false,
    ),
    codexWork(command, true),
  ]
  assert.equal(
    summary(rows),
    '1 read · 2 commands · 1 file change · 1 agent · 1 tool call · 2 failed · Running · Command · npm test',
  )
  assert.equal(rows[0].detail, 'missing')
  assert.equal(rows[1].title, 'Agent · Check files')
  assert.equal(rows[2].detail, 'foo\n+ bar')
  assert.doesNotMatch(JSON.stringify(rows), /hidden/)
  const reasoning = codexWork({ id: 'x', type: 'reasoning', content: ['hidden'], summary: ['Checking files'] }, true)
  assert.equal(reasoning.detail, 'Checking files')
  assert.doesNotMatch(JSON.stringify(reasoning), /hidden/)
  assert.ok(codexWork({ ...command, status: 'declined' }, false).failed)
})
test('Claude marks every line of a multiline edit for the chat diff', () => {
  const row = claudeWork('assistant', {
    type: 'tool_use',
    id: 'edit',
    name: 'MultiEdit',
    input: {
      file_path: 'a.js',
      edits: [
        { old_string: 'one\n  two\n', new_string: '하나\n  둘' },
        { old_string: '', new_string: 'three' },
      ],
    },
  })
  assert.equal(row.detail, 'a.js\n- one\n-   two\n+ 하나\n+   둘\n+ three')
})
test('Command streams coalesce, prefer final output and cancel queued updates', async () => {
  const sent = []
  const items = new Map([['run', { ...command }]])
  const stream = commandStream(items, (msg) => sent.push(msg))
  stream.append('unknown', 'no')
  for (let i = 0; i < 1000; i++) stream.append('run', 'line.' + i + '\n')
  await new Promise((resolve) => setTimeout(resolve, 330))
  assert.equal(sent.length, 1)
  assert.match(sent[0].work.detail, /line\.0\n[\s\S]*line\.999$/)
  stream.append('run', 'more\n')
  assert.equal(
    stream.finish({ id: 'run', aggregatedOutput: 'last', exitCode: 0 }).detail,
    'npm test\nlast\nExit code 0',
  )
  stream.append('run', 'late')
  stream.dispose()
  await new Promise((resolve) => setTimeout(resolve, 330))
  assert.equal(sent.length, 1)
})
test('Tool ids are scoped to a turn. Steering and interrupted turns keep the correct rows', () => {
  const chat = { messages: [{ body: 'first' }] }
  const start = claudeWork(
    'assistant',
    { type: 'tool_use', id: 'run', name: 'Read', input: { file_path: 'doc', password: 'secret' } },
    'agent',
  )
  const end = claudeWork('user', {
    type: 'tool_result',
    tool_use_id: 'run',
    is_error: true,
    content: [
      { type: 'text', text: 'Denied' },
      { type: 'image', data: 'secret' },
    ],
  })
  updateWork(chat, start)
  chat.messages.push({ body: 'steer' })
  updateWork(chat, end)
  updateWork(chat, start)
  assert.equal(chat.messages[0].work.length, 1)
  assert.equal(chat.messages[0].work[0].parent, 'agent')
  assert.equal(chat.messages[0].work[0].detail, 'doc\n\nDenied')
  assert.equal(chat.messages[0].work[0].failed, true)
  assert.ok(matchesWork(chat.messages[0].work[0], 'denied'))
  assert.doesNotMatch(JSON.stringify(chat), /secret/)
  finishWork(chat, 'done')
  updateWork(chat, end)
  assert.equal(chat.messages[1].work, undefined)
  updateWork(chat, codexWork(command, true))
  finishWork(chat, 'idle')
  assert.equal(chat.messages[1].work[0].interrupted, 'Stopped')
  assert.equal(chat.messages[1].work[0].running, false)
})
test('Long tool history stays bounded without evicting prompts or answers', () => {
  const chat = { messages: [] }
  const output = '한'.repeat(30000)
  for (let i = 0; i < 150; i++) {
    chat.messages.push({ body: String(i) })
    updateWork(chat, codexWork({ ...command, aggregatedOutput: output, exitCode: 0 }, false))
    finishWork(chat, 'done')
  }
  const rows = chat.messages.flatMap((m) => m.work)
  assert.equal(chat.messages.length, 150)
  assert.equal(rows.length, 128)
  assert.ok(rows.reduce((n, r) => n + r.detail.length, 0) <= 256 * 1024)
  assert.match(rows.at(-1).detail, /^npm test\n한+[\s\S]*Exit code 0$/)
})

test('Claude child remains stoppable after its parent delivers the result', () => {
  const sent = [], events = []
  let ended = 0
  const stdin = { writable: true, write: data => sent.push(JSON.parse(data)) }
  const rpc = require('../claude.cjs').claude({ stdin }, { input: 'work' },
    e => events.push(e), () => ended++, () => null)
  rpc.receive({ type: 'control_response', response: { request_id: sent[0].request_id, subtype: 'success' } })
  rpc.receive({ type: 'system', subtype: 'task_started', task_id: 'child', tool_use_id: 'agent',
    task_type: 'local_agent', is_backgrounded: true })
  rpc.receive({ type: 'result' })
  assert.equal(ended, 0)
  assert.throws(() => rpc.stopTask('other'))
  rpc.stopTask('child')
  assert.deepEqual(sent.at(-1).request, { subtype: 'stop_task', task_id: 'child' })
  rpc.receive({ type: 'system', subtype: 'task_notification', task_id: 'child', status: 'stopped' })
  assert.equal(ended, 1)
  assert.equal(events.at(-1).work.interrupted, 'Stopped')
})

test('Claude waits for the answer after a resumed session reports an unfinished command', () => {
  const sent = [], events = [], ends = []
  const stdin = { writable: true, write: (data) => sent.push(JSON.parse(data)) }
  const rpc = require('../claude.cjs').claude({ stdin }, { input: 'work', resume: 'session' },
    (e) => events.push(e), (e) => ends.push(e), require('../chat.cjs').parse)
  rpc.receive({ type: 'control_response', response: { request_id: sent[0].request_id, subtype: 'success' } })
  // Frame order recorded from Claude Code 2.1.355.
  const origin = { kind: 'task-notification' }
  rpc.receive({ type: 'system', subtype: 'task_notification', task_id: 'old', status: 'stopped',
    reason: 'unfinished_at_resume' })
  rpc.receive({ type: 'system', subtype: 'init', session_id: 'session' })
  rpc.receive({ type: 'result', result: '', num_turns: 0, origin })
  assert.deepEqual(ends, [])
  rpc.receive({ type: 'system', subtype: 'init', session_id: 'session' })
  rpc.receive({ type: 'user', isReplay: true, message: { content: [{ type: 'text', text: 'work' }] } })
  rpc.receive({ type: 'result', result: 'PONG' })
  assert.deepEqual(ends, [null])
  assert.deepEqual(events.filter((e) => 'text' in e).map((e) => e.text), ['PONG'])
})

test('Claude reports a requested compaction but not an automatic one', () => {
  for (const [trigger, texts] of [['manual', ['Conversation compacted.']], ['auto', []]]) {
    const sent = [], events = [], ends = []
    const stdin = { writable: true, write: (data) => sent.push(JSON.parse(data)) }
    const rpc = require('../claude.cjs').claude({ stdin }, { input: '/compact', resume: 'session' },
      (e) => events.push(e), (e) => ends.push(e), require('../chat.cjs').parse)
    rpc.receive({ type: 'control_response', response: { request_id: sent[0].request_id, subtype: 'success' } })
    // Frame order recorded from Claude Code 2.1.357.
    rpc.receive({ type: 'system', subtype: 'init', session_id: 'session' })
    rpc.receive({ type: 'system', subtype: 'compact_boundary', compact_metadata: { trigger } })
    rpc.receive({ type: 'user', isReplay: true, message: { content: '<local-command-stdout>Compacted </local-command-stdout>' } })
    rpc.receive({ type: 'result', result: '', num_turns: 0 })
    assert.deepEqual(ends, [null])
    assert.deepEqual(events.map((e) => e.text).filter(Boolean), texts)
  }
})

test('Claude reports on a finished background agent before the turn ends', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  // Frame order recorded from Claude Code: system/task_updated and the notification
  // are followed by another request, unless a request in the same turn already saw them.
  function run() {
    const sent = [], events = [], ends = []
    const stdin = { writable: true, write: (data) => sent.push(JSON.parse(data)) }
    const rpc = require('../claude.cjs').claude({ stdin }, { input: 'work' },
      (e) => events.push(e), (e) => ends.push(e), require('../chat.cjs').parse)
    const system = (fields) => rpc.receive({ type: 'system', ...fields })
    rpc.receive({ type: 'control_response', response: { request_id: sent[0].request_id, subtype: 'success' } })
    system({ subtype: 'task_started', task_id: 'child', tool_use_id: 'agent',
      task_type: 'local_agent', is_backgrounded: true })
    return { events, ends, system,
      finish: () => system({ subtype: 'task_notification', task_id: 'child', status: 'completed' }),
      request: () => system({ subtype: 'status', status: 'requesting' }),
      result: (text, cost) => rpc.receive({ type: 'result', result: text, total_cost_usd: cost,
        usage: { input_tokens: 10, output_tokens: 5 } }) }
  }
  const late = run()
  late.result('started', 0.1)
  late.finish()
  assert.equal(late.ends.length, 0)
  late.request()
  t.mock.timers.tick(20000)
  assert.equal(late.ends.length, 0)
  late.result('final: child-ok', 0.2)
  assert.deepEqual(late.ends, [null])
  assert.ok(late.events.some((e) => e.text === 'final: child-ok'))
  const { usage } = late.events.findLast((e) => e.usage)
  assert.equal(usage.output_tokens, 10)
  const { account, restoreUsage } = require('../transcript-work.cjs')
  const chat = {}
  account(chat, { usage: { input_tokens: 1, output_tokens: 1, cost: 1 } })
  let previous
  for (const e of late.events.filter((e) => e.usage)) {
    account(chat, e, previous)
    previous = e.usage
  }
  assert.equal(chat.tokens, 32)
  assert.ok(Math.abs(chat.cost - 1.2) < 1e-9)
  // Reattaching replaces the totals, however often the host sends a snapshot.
  const context = { used: 150, window: 1000 }
  const rows = [{ own: true }, { stats: { usage: { input_tokens: 100, output_tokens: 50 }, context } }]
  for (let i = 0; i < 2; i++) restoreUsage(chat, rows)
  assert.equal(chat.tokens, 150)
  assert.deepEqual(chat.context, context)
  // The running turn's usage came with the snapshot. Its last report includes it.
  const partial = { input_tokens: 10, output_tokens: 5 }
  account(chat, { usage: partial })
  account(chat, { usage: { input_tokens: 20, output_tokens: 10 } }, partial)
  assert.equal(chat.tokens, 180)

  const seen = run()
  seen.finish()
  seen.request()
  seen.result('child-ok')
  assert.deepEqual(seen.ends, [null])

  const silent = run()
  silent.finish()
  silent.result('done')
  t.mock.timers.tick(9999)
  assert.equal(silent.ends.length, 0)
  t.mock.timers.tick(1)
  assert.equal(silent.ends.length, 1)
})

test('Claude answers a steer still queued when the first answer ends', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  function run() {
    const sent = [], events = [], ends = []
    const stdin = { writable: true, write: (data) => sent.push(JSON.parse(data)) }
    const rpc = require('../claude.cjs').claude({ stdin }, { input: 'count' },
      (e) => events.push(e), (e) => ends.push(e), require('../chat.cjs').parse)
    rpc.receive({ type: 'control_response', response: { request_id: sent[0].request_id, subtype: 'success' } })
    rpc.receive({ type: 'system', subtype: 'init', session_id: 'session' })
    const echo = (text) => rpc.receive({ type: 'user', isReplay: true, message: { content: [{ type: 'text', text }] } })
    echo('count')
    rpc.steer('also two', [], () => {})
    return { rpc, events, ends, echo }
  }
  // Frame order recorded from Claude Code 2.1.358.
  const late = run()
  late.rpc.receive({ type: 'result', result: 'one' })
  assert.deepEqual(late.ends, [])
  late.rpc.receive({ type: 'system', subtype: 'init', session_id: 'session' })
  late.rpc.receive({ type: 'system', subtype: 'status', status: 'requesting' })
  late.echo('also two')
  t.mock.timers.tick(20000)
  assert.deepEqual(late.ends, [])
  late.rpc.receive({ type: 'result', result: 'two' })
  assert.deepEqual(late.ends, [null])
  assert.deepEqual(late.events.map((e) => e.text).filter(Boolean), ['one', 'two'])
  // A steer read between two tool calls is already part of this answer.
  const seen = run()
  seen.echo('also two')
  seen.rpc.receive({ type: 'result', result: 'one two' })
  assert.deepEqual(seen.ends, [null])
  // One that is never read does not hold the turn open.
  const lost = run()
  lost.rpc.receive({ type: 'result', result: 'one' })
  t.mock.timers.tick(10000)
  assert.deepEqual(lost.ends, [undefined])
})

test('A Claude agent moved to the background keeps the turn open', () => {
  const sent = [], ends = []
  const stdin = { writable: true, write: (data) => sent.push(JSON.parse(data)) }
  const rpc = require('../claude.cjs').claude({ stdin }, { input: 'work' }, () => {}, (e) => ends.push(e), () => null)
  rpc.receive({ type: 'control_response', response: { request_id: sent[0].request_id, subtype: 'success' } })
  rpc.receive({ type: 'system', subtype: 'task_started', task_id: 'child', tool_use_id: 'agent',
    task_type: 'local_agent', is_backgrounded: false })
  rpc.receive({ type: 'system', subtype: 'task_updated', task_id: 'child', patch: { is_backgrounded: true } })
  rpc.receive({ type: 'result' })
  assert.deepEqual(ends, [])
  rpc.dispose()
})
