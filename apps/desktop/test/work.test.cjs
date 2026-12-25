// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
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
  const sent = [], events = [], notes = []
  let ended = 0, released = 0
  const stdin = { writable: true, write: data => sent.push(JSON.parse(data)) }
  const rpc = require('../claude.cjs').claude({ stdin }, { input: 'work' },
    e => events.push(e), () => ended++, () => null, { note: e => notes.push(e), release: () => released++ })
  rpc.receive({ type: 'control_response', response: { request_id: sent[0].request_id, subtype: 'success' } })
  rpc.receive({ type: 'system', subtype: 'task_started', task_id: 'child', tool_use_id: 'agent',
    task_type: 'local_agent', is_backgrounded: true })
  rpc.receive({ type: 'result' })
  assert.equal(ended, 1)
  assert.equal(rpc.running(), true)
  assert.throws(() => rpc.stopTask('other'))
  rpc.stopTask('child')
  assert.deepEqual(sent.at(-1).request, { subtype: 'stop_task', task_id: 'child' })
  rpc.receive({ type: 'system', subtype: 'task_notification', task_id: 'child', status: 'stopped' })
  assert.deepEqual([ended, released, rpc.running()], [1, 1, false])
  assert.equal(notes.at(-1).work.interrupted, 'Stopped')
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
    if (trigger === 'manual') {
      // Nothing else reports how much context is left.
      assert.deepEqual(ends, [])
      const { request_id, request } = sent.at(-1)
      assert.equal(request.subtype, 'get_context_usage')
      rpc.receive({ type: 'control_response', response: { request_id, subtype: 'success',
        response: { totalTokens: 1200, maxTokens: 200000 } } })
      assert.deepEqual(events.at(-1).context, { used: 1200, window: 200000 })
    }
    assert.deepEqual(ends, [null])
    assert.deepEqual(events.map((e) => e.text).filter(Boolean), texts)
  }
})

// Frames recorded from Claude Code 2.1.358. The replies go to `sent`.
function claudeChat(settings = {}) {
  const sent = [], notes = [], turns = [], released = []
  const stdin = { writable: true, write: (data) => sent.push(JSON.parse(data)) }
  const turn = (name) => {
    const t = { name, events: [], ends: [] }
    turns.push(t)
    return [(e) => t.events.push(e), (e) => t.ends.push(e)]
  }
  const context = { input: 'work', settings, ...(settings.usageTotal && { resume: 'session' }) }
  const rpc = require('../claude.cjs').claude({ stdin }, context, ...turn('work'), require('../chat.cjs').parse, {
    automatic: (name) => {
      const [emit, finish] = turn(name)
      return { context: { settings }, emit, finish }
    },
    note: (e) => notes.push(e),
    release: () => released.push(1),
  })
  const system = (subtype, fields) => rpc.receive({ type: 'system', subtype, ...fields })
  const say = (content, parent_tool_use_id) =>
    rpc.receive({ type: 'assistant', parent_tool_use_id, message: { content: [content] } })
  rpc.receive({ type: 'control_response', response: { request_id: sent[0].request_id, subtype: 'success' } })
  system('init', { session_id: 'session' })
  return { rpc, sent, notes, turns, released, system, say,
    next: (input, settings = {}) => rpc.start({ input, settings }, ...turn(input)),
    texts: () => turns.map((t) => t.events.map((e) => e.text).filter(Boolean)),
    result: (result, cost, fields) => rpc.receive({ type: 'result', result, total_cost_usd: cost,
      usage: { input_tokens: 10, output_tokens: 5 }, ...fields }) }
}
const background = (chat, id = 'sh', fields) => {
  chat.say({ type: 'tool_use', id, name: 'Bash', input: { command: 'make', run_in_background: true } })
  chat.system('task_started', { task_id: id, tool_use_id: id, task_type: 'local_bash',
    is_backgrounded: true, description: 'Build', ...fields })
}

test('A background command outlives its Claude turn and is reported in a turn of its own', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const file = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-shell-')), 'out')
  t.after(() => fs.rmSync(path.dirname(file), { recursive: true }))
  fs.writeFileSync(file, 'x'.repeat(3000) + '\n경고 없음\nfinished\n')
  const c = claudeChat()
  background(c)
  c.result('started', 0.1)
  assert.deepEqual(c.turns[0].ends, [null])
  assert.equal(c.rpc.running(), true)
  // The conversation goes on in the same process.
  c.next('second')
  assert.equal(c.sent.at(-1).message.content[0].text, 'second')
  c.rpc.receive({ type: 'user', isReplay: true, message: { content: [] } })
  c.result('second answer', 0.3)
  assert.deepEqual(c.turns[1].ends, [null])
  assert.ok(Math.abs(c.turns[1].events.findLast((e) => e.usage).usage.cost - 0.2) < 1e-9)
  c.system('task_updated', { task_id: 'sh', patch: { status: 'completed' } })
  c.system('task_notification', { task_id: 'sh', tool_use_id: 'sh', status: 'completed',
    summary: 'Build completed (exit code 0)', output_file: file })
  const { work } = c.notes.at(-1)
  assert.equal(work.running, false)
  assert.equal(work.output, 'Build completed (exit code 0)\n경고 없음\nfinished')
  t.mock.timers.tick(9000)
  c.system('init', { session_id: 'session' })
  c.result('The build is ready.', 0.4)
  assert.equal(c.turns[2].name, 'Background work finished · Build')
  assert.deepEqual(c.texts(), [['started'], ['second answer'], ['The build is ready.']])
  assert.deepEqual([c.turns[2].ends, c.rpc.running()], [[null], false])
  // Without a report the process is let go.
  const silent = claudeChat()
  background(silent)
  silent.result('started')
  silent.system('task_notification', { task_id: 'sh', status: 'completed' })
  t.mock.timers.tick(9999)
  assert.equal(silent.released.length, 0)
  t.mock.timers.tick(1)
  assert.equal(silent.released.length, 1)
})

test('Stopping a Claude turn keeps its background command, and settings change in place', () => {
  const c = claudeChat({ model: 'haiku' })
  assert.equal(c.rpc.interrupt(), false)
  background(c)
  c.rpc.interrupt()
  assert.equal(c.sent.at(-1).request.subtype, 'interrupt')
  c.result(undefined, undefined, { is_error: true })
  assert.deepEqual([c.turns[0].ends, c.rpc.running()], [[undefined], true])
  c.next('go on', { effort: 'low', access: 'acceptEdits' })
  const changes = c.sent.slice(-3)
  assert.deepEqual(changes.map((p) => p.request), [
    { subtype: 'set_model', model: 'default' },
    { subtype: 'apply_flag_settings', settings: { effortLevel: 'low' } },
    { subtype: 'set_permission_mode', mode: 'acceptEdits' },
  ])
  for (const { request_id } of changes)
    c.rpc.receive({ type: 'control_response', response: { request_id, subtype: 'success' } })
  assert.equal(c.sent.at(-1).message.content[0].text, 'go on')
  c.rpc.dispose()
  assert.deepEqual(c.notes.at(-1).work, { id: 'sh', running: false, interrupted: 'Stopped' })
})

test('A background agent asks for approval in a turn that ends with the answer', () => {
  const c = claudeChat()
  c.say({ type: 'tool_use', id: 'agent', name: 'Agent', input: { description: 'Find callers' } })
  c.system('task_started', { task_id: 't', tool_use_id: 'agent', task_type: 'local_agent', is_backgrounded: true })
  c.result('started')
  c.say({ type: 'tool_use', id: 'call', name: 'Bash', input: { command: 'make' } }, 'agent')
  const ask = (request_id) => c.rpc.receive({ type: 'control_request', request_id, request: {
    subtype: 'can_use_tool', tool_name: 'Bash', input: { command: 'make' }, tool_use_id: 'call' } })
  ask('one')
  const [, asked] = c.turns
  const { approval } = asked.events[0]
  assert.equal(asked.name, 'Background work needs your answer')
  assert.equal(approval.title, 'Allow Bash · Agent · Find callers')
  c.rpc.answer(approval.key, 'Allow once')
  assert.equal(c.sent.at(-1).response.response.behavior, 'allow')
  assert.deepEqual([asked.ends, c.rpc.running()], [[undefined], true])
  // Stopping that turn refuses the request.
  ask('two')
  c.rpc.interrupt()
  assert.equal(c.sent.at(-1).response.response.behavior, 'deny')
  assert.equal(c.turns[2].ends.length, 1)
  c.rpc.dispose()
})

test('Claude keeps what it writes before a tool call, and the result does not repeat the end', () => {
  const c = claudeChat()
  c.say({ type: 'text', text: 'Looking now.' })
  c.say({ type: 'text', text: 'inside an agent' }, 'agent')
  c.say({ type: 'text', text: 'Finished.' })
  c.result('Finished.')
  assert.deepEqual(c.texts(), [['Looking now.', 'Finished.']])
})

test('Claude shows that it retries a failed request', () => {
  const c = claudeChat()
  c.system('api_retry', { attempt: 2, max_retries: 10, error_status: 529 })
  assert.deepEqual(c.turns[0].events.at(-1),
    { retry: 'retrying', activity: 'Retrying the request · attempt 2 of 10 · API error 529' })
  c.say({ type: 'text', text: 'ok' })
  assert.ok(c.turns[0].events.some((e) => e.retry === null))
  c.rpc.dispose()
})

test('A resumed Claude session counts only the cost of the new turn', () => {
  const cost = (settings, total) => {
    const c = claudeChat(settings)
    c.result('ok', total)
    return c.turns[0].events.find((e) => e.usage)
  }
  const { usage, usageTotal } = cost({ usageTotal: { cost: 0.2 } }, 0.3)
  assert.ok(Math.abs(usage.cost - 0.1) < 1e-9)
  assert.deepEqual(usageTotal, { cost: 0.3 })
  // An older CLI starts each process at zero.
  assert.equal(cost({ usageTotal: { cost: 0.2 } }, 0.05).usage.cost, 0.05)
  const parent = { provider: 'claude', sessionId: '126c1265-00fd-47c1-a530-a0b922fc5b46', usageTotal }
  assert.deepEqual(require('../fork.cjs').fork(parent).usageTotal, usageTotal)
})

test('Background work keeps its row after the turn that started it', () => {
  const { updateWork, finishWork } = require('../transcript-work.cjs')
  const chat = { messages: [{ own: true, body: 'one' }] }
  const row = { id: 'agent', title: 'Agent', detail: '', kind: 'agent', running: true }
  updateWork(chat, { ...row, background: true })
  updateWork(chat, { ...row, id: 'child', parent: 'agent' })
  updateWork(chat, { ...row, id: 'plain' })
  finishWork(chat, 'done')
  chat.messages.push({ own: true, body: 'two' })
  updateWork(chat, { id: 'child', running: false })
  updateWork(chat, { ...row, id: 'later', parent: 'agent' })
  updateWork(chat, { id: 'agent', running: false, output: 'done' })
  const [first, second] = chat.messages
  assert.deepEqual(first.work.map((r) => [r.id, r.running, r.interrupted]), [
    ['agent', false, undefined], ['child', false, undefined], ['plain', false, 'Incomplete'], ['later', true, undefined]])
  assert.equal(second.work, undefined)
  // A lost connection ends everything.
  const lost = { messages: [{ own: true, body: 'one' }] }
  updateWork(lost, { ...row, background: true })
  finishWork(lost, 'blocked')
  assert.equal(lost.messages[0].work[0].interrupted, 'Incomplete')
})

test('A turn that reports twice counts its usage once', () => {
  const c = claudeChat()
  c.rpc.receive({ type: 'user', isReplay: true, message: { content: [] } })
  c.rpc.steer('also', [], () => {})
  c.result('started', 0.1)
  c.system('status', { status: 'requesting' })
  c.rpc.receive({ type: 'user', isReplay: true, message: { content: [] } })
  c.result('final: child-ok', 0.2)
  const [late] = c.turns
  assert.deepEqual(late.ends, [null])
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

test('A Claude agent moved to the background keeps the connection', () => {
  const c = claudeChat()
  c.system('task_started', { task_id: 'child', tool_use_id: 'agent', task_type: 'local_agent', is_backgrounded: false })
  c.system('task_updated', { task_id: 'child', patch: { is_backgrounded: true } })
  c.result('ok')
  assert.deepEqual([c.turns[0].ends, c.rpc.running()], [[null], true])
  c.rpc.dispose()
})
