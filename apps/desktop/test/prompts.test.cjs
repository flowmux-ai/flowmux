// SPDX-License-Identifier: GPL-3.0-or-later
require('./fixture-path.cjs')
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { claude, permission } = require('../claude.cjs')
const { parse } = require('../chat.cjs')
const { questions } = require('../prompts.cjs')
const tool = (tool_name, input) => ({ subtype: 'can_use_tool', tool_name, input })
test('Patch previews keep permission scope and metadata, escaping control characters', () => {
  const { approval } = require('../codex.cjs')
  const method = 'item/fileChange/requestApproval'
  const changes = [
    { path: 'old', kind: { move_path: 'new' }, diff: '- old\n+ new\u202e' },
    { path: 'two', diff: '+ next' },
  ]
  const preview = approval(method, { grantRoot: '/project' }, { changes })
  assert.equal(preview.diff, true)
  assert.match(preview.detail, /grantRoot.*\/project[\s\S]*move_path.*new.*\n- old\n\+ new\\u202e\n.*two.*\n\+ next/)
  assert.equal(preview.once, undefined)
  const unknown = approval(method, {}, { changes: [{ path: 'foo', diff: { type: 'binary' } }] })
  assert.equal(unknown.diff, false)
  assert.match(unknown.detail, /binary/)
})
test('Oversized approvals clip only the preview and keep existing permission restrictions', () => {
  const { approval } = require('../codex.cjs')
  const { promptQueue } = require('../prompts.cjs')
  const big = 'x'.repeat(34000)
  const input = { file_path: 'big.txt', content: big }
  const command = { command: big }
  const changes = { changes: [{ path: 'big.txt', diff: '+' + big }] }
  const permissions = { network: { hosts: [big] } }
  const prompts = [
    permission(tool('Write', input)),
    approval('item/commandExecution/requestApproval', command),
    approval('item/fileChange/requestApproval', {}, changes),
    approval('item/permissions/requestApproval', { permissions }),
  ]
  for (const [i, prompt] of prompts.entries()) {
    const events = [],
      sent = []
    const q = promptQueue(
      'test',
      (e) => events.push(e),
      (...args) => sent.push(args),
    )
    q.add(i, prompt)
    const view = events.at(-1).approval
    assert.ok(view.detail.endsWith('\n… (truncated)'))
    assert.equal(view.detail.length, 32768 + '\n… (truncated)'.length)
    assert.ok(view.labels[0].startsWith('Allow'))
    q.answer(view.key, view.labels[0])
    assert.deepEqual(sent, [[i, prompt.choices[0][1]]])
    if (i === 0) assert.equal(sent[0][1].updatedInput, input)
    if (i === 3) assert.equal(sent[0][1].permissions, permissions)
    assert.throws(() => q.answer(view.key, view.labels[0]))
  }
  for (const prompt of [
    approval('item/fileChange/requestApproval', {}, changes, true),
    approval('item/commandExecution/requestApproval', {
      ...command,
      availableDecisions: ['decline'],
    }),
  ])
    assert.deepEqual(
      prompt.choices.map(([label]) => label),
      ['Deny'],
    )
  for (const prompt of [
    permission({ ...tool('Write', input), blocked_path: '/tmp' }),
    permission(tool('Bash', { command: big, dangerouslyDisableSandbox: true })),
    prompts[3],
  ])
    assert.equal(prompt.once, undefined)
  assert.equal(permission(tool('', input)), undefined)
  assert.equal(permission(tool('Write', [])), undefined)
})

for (const provider of ['codex', 'claude']) {
  for (const automatic of [false, true]) {
    test(
      `${provider} live fixture allows an oversized file, auto-allow ${automatic}`,
      { timeout: 10000 },
      async (t) => {
        const events = [],
          done = Promise.withResolvers()
        const worker = require('../chat.cjs').chat(
          (e) => {
            events.push(e)
            if (e.approval) {
              assert.equal(automatic, false)
              assert.ok(e.approval.detail.endsWith('\n… (truncated)'))
              worker.answer('large', e.approval.key, 'Allow once')
            }
            if (['done', 'blocked'].includes(e.status)) done.resolve(e)
          },
          require('./chat-fixture.cjs'),
          () => ({ chat_auto_allow: automatic, chat_auto_allow_agents: ['Codex', 'Claude'] }),
        )
        t.after(() => worker.prune(new Set()))
        worker.start('large', provider, process.cwd(), 'Oversized file')
        const end = await done.promise
        assert.equal(end.status, 'done', end.error)
        assert.equal(events.filter((e) => e.approval).length, automatic ? 0 : 1)
        assert.equal(
          events.filter((e) => e.activity?.includes('Automatically allowed once')).length,
          automatic ? 1 : 0,
        )
        assert.equal(events.filter((e) => e.turn).length, 1)
      },
    )
  }
}

test('Auto-allow excludes plans, expanded access, unknown tools and session-only decisions', () => {
  const { approval } = require('../codex.cjs')
  const command = (params, plan = false) =>
    approval(
      'item/commandExecution/requestApproval',
      { command: 'pwd', ...params },
      undefined,
      plan,
    )
  assert.deepEqual(command({}).once, { decision: 'accept' })
  for (const prompt of [
    command({}, true),
    command({ availableDecisions: ['acceptForSession', 'decline'] }),
    command({ networkApprovalContext: {} }),
    command({ additionalPermissions: {} }),
    command({ permissions: {} }),
    approval('item/fileChange/requestApproval', { grantRoot: '/tmp' }),
    approval('item/permissions/requestApproval', { permissions: { network: { enabled: true } } }),
    permission(tool('ExitPlanMode', { plan: 'Review' })),
    permission(tool('UnknownTool', {})),
    permission(tool('Bash', { command: 'pwd', dangerouslyDisableSandbox: true })),
    permission({ ...tool('Read', {}), blocked_path: '/tmp' }),
  ])
    assert.equal(prompt.once, undefined)
})
test('A queued question stays active across a permission change and replies never install Claude rules', () => {
  const sent = [],
    events = []
  let active = false
  const q = require('../prompts.cjs').promptQueue(
    'claude',
    (e) => events.push(e),
    (...args) => sent.push(args),
    () => active,
  )
  const input = { command: 'pwd' }
  const prompt = permission({
    ...tool('Bash', input),
    permission_suggestions: [{ type: 'addRules' }],
  })
  q.add('ask', permission(tool('AskUserQuestion', { questions: [{ question: 'Q' }] })))
  const key = events[0].approval.key
  q.add('a', prompt)
  q.add('b', prompt)
  q.remove('b')
  active = true
  q.refreshPermissions()
  q.refreshPermissions()
  q.add('c', prompt)
  assert.equal(q.has('a'), true)
  assert.deepEqual(
    sent,
    ['a', 'c'].map((id) => [id, { behavior: 'allow', updatedInput: input }]),
  )
  assert.equal(events.filter((e) => e.approval).length, 1)
  assert.deepEqual(
    events.filter((e) => e.receipt).map((e) => e.receipt.label),
    [
      'Request closed',
      ...Array(2).fill('Allow once · Allowed automatically by an experimental option'),
    ],
  )
  q.answer(key, 'Skip')
  assert.equal(events.at(-2).receipt.label, 'Skip')
  assert.equal(events.at(-1).approval, null)
})
test('Claude approvals show the command or change, the reason and the asking agent', () => {
  const show = (name, input, fields, agent) => permission({ ...tool(name, input), ...fields }, agent)
  const run = show('Bash', { command: 'make \u202efdp', description: 'Build' },
    { decision_reason: 'Writes outside the folder', blocked_path: '/etc' }, 'Agent · Inspect')
  assert.equal(run.title, 'Allow Bash · Agent · Inspect')
  assert.equal(run.detail,
    'Build\n\n$ make \\u202efdp\n\nReason: Writes outside the folder\n\nNeeds access to: /etc')
  assert.equal(show('Edit', { file_path: 'a.txt', old_string: 'one\ntwo', new_string: 'three', replace_all: false }).detail,
    'a.txt\n\n-one\n-two\n+three')
  // Whatever the summary leaves out stays visible.
  assert.match(show('Bash', { command: 'ls', dangerouslyDisableSandbox: true }).detail, /dangerouslyDisableSandbox/)
  assert.equal(show('mcp__x', { a: 1 }).detail, JSON.stringify({ a: 1 }, null, 2))
})
test('A decision shows its request, without rules, and history leaves it out', () => {
  const { savedReceipt, appendReceipt } = require('../receipts.cjs')
  const events = []
  const q = require('../prompts.cjs').promptQueue('claude', (e) => events.push(e), () => {}, () => true)
  q.add('a', permission({
    ...tool('Bash', { command: 'git status' }),
    permission_suggestions: [{ type: 'addRules' }],
  }))
  q.add('b', permission(tool('Write', { content: 'x'.repeat(40000) })))
  const [bash, write] = events.map((e) => e.receipt)
  assert.match(bash.detail, /git status/)
  assert.doesNotMatch(bash.detail, /addRules/)
  assert.equal(write.detail.length, 4096)
  assert.doesNotMatch(JSON.stringify(savedReceipt(bash)), /git status/)
  const target = {}
  for (let i = 0; i < 20; i++) appendReceipt(target, write)
  assert.equal(target.receipts.length, 20)
})
test('History keeps recent decisions and never indexes secret answers or raw request keys', () => {
  const { receipt, appendReceipt, matchesReceipt } = require('../receipts.cjs')
  const target = {}
  for (let i = 0; i < 50; i++)
    appendReceipt(target, receipt({ title: 'Ask ' + i, key: 'hidden' }, 'Deny'))
  assert.equal(target.receipts.length, 32)
  assert.equal(target.receipts[0].title, 'Ask 18')
  const card = receipt(
    { title: 'Answer', questions: [{ title: 'Secret', secret: true }, { title: 'OS' }] },
    'Answer',
    ['hidden', 'PowerShell'],
  )
  assert.equal(matchesReceipt(card, 'powershell'), true)
  assert.equal(matchesReceipt(card, 'hidden'), false)
  appendReceipt(target, card)
  assert.doesNotMatch(JSON.stringify(target), /hidden/)
})
test('General reset clears the independent switch and list, invalid writes cannot enable either', (t) => {
  const fs = require('node:fs')
  const dir = fs.mkdtempSync(
    require('node:path').join(require('node:os').tmpdir(), 'flowmux-pref-'),
  )
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  const open = () => require('../profile.cjs').profile(dir, true, {})
  fs.writeFileSync(
    require('node:path').join(dir, 'options.json'),
    JSON.stringify({ chat_auto_allow: true, chat_auto_allow_agents: ['Claude'] }),
  )
  const p = open()
  assert.equal(p.options.chat_auto_allow, undefined)
  assert.equal(p.configure().chat_auto_allow, undefined)
  assert.deepEqual(p.options.chat_auto_allow_agents, ['Claude'])
  assert.throws(() => p.configure({ chat_auto_allow: 'true' }))
  assert.throws(() => p.configure({ agy_cli_auto_allow: 'true' }))
  assert.throws(() => p.configure({ chat_auto_allow_agents: 'Codex' }))
  assert.throws(() => p.configure({ chat_auto_allow_agents: ['Claude', null] }))
  p.configure({ chat_auto_allow: true, chat_auto_allow_agents: ['Codex'] })
  assert.equal(open().options.chat_auto_allow, true)
  assert.equal(open().options.agy_cli_auto_allow, undefined)
  p.configure({ agy_cli_auto_allow: true })
  p.configure({ chat_auto_allow: false })
  assert.equal(open().options.agy_cli_auto_allow, true)
  assert.deepEqual(open().options.chat_auto_allow_agents, ['Codex'])
  p.configure(undefined, true)
  assert.equal(open().options.chat_auto_allow_agents, undefined)
  assert.equal(open().options.chat_auto_allow, undefined)
  assert.equal(open().options.agy_cli_auto_allow, undefined)
})
test('Claude plan, suggestions and questions retain the exact provider payload only for the chosen response', () => {
  const input = { command: 'pwd' },
    rules = [{ type: 'addRules', rules: [{ toolName: 'Bash', ruleContent: 'pwd' }] }]
  const prompt = permission({ ...tool('Bash', input), permission_suggestions: rules })
  assert.deepEqual(
    prompt.choices.map((c) => c[0]),
    ['Allow once', 'Always allow', 'Deny'],
  )
  assert.deepEqual(prompt.choices[0][1], { behavior: 'allow', updatedInput: input })
  assert.deepEqual(prompt.choices[1][1].updatedPermissions, rules)
  assert.equal(prompt.choices[2][1].behavior, 'deny')
  const plan = permission(tool('ExitPlanMode', { plan: '## Plan' }))
  assert.equal(plan.markdown, true)
  assert.equal(plan.choices[1][1].behavior, 'deny')
  assert.equal(permission(tool('AskUserQuestion', {})), undefined)
  assert.equal(
    questions('codex', [
      { id: 'a', question: 'Q' },
      { id: 'a', question: 'Q2' },
    ]),
    undefined,
  )
})
test('Claude prompts are cancelable, single use and ordered across questions and tool requests', (t) => {
  const calls = [],
    events = []
  const rpc = claude(
    { stdin: { writable: true, write: (s) => calls.push(JSON.parse(s)) } },
    { input: 'Hi' },
    (e) => events.push(e),
    assert.fail,
    parse,
  )
  t.after(rpc.dispose)
  rpc.receive({
    type: 'control_response',
    response: { request_id: calls[0].request_id, subtype: 'success' },
  })
  const ask = (request_id, request) => rpc.receive({ type: 'control_request', request_id, request })
  const question = tool('AskUserQuestion', {
    questions: [
      { question: 'A', multiSelect: true, options: [{ label: 'one' }, { label: 'two' }] },
      { question: 'B' },
    ],
  })
  ask('q', question)
  ask('other', tool('Read', { file_path: 'README.md' }))
  const first = events.at(-1).approval
  assert.equal(first.questions[0].multiple, true)
  rpc.answer(first.key, 'Answer', ['one, two', 'yes'])
  assert.deepEqual(calls.at(-1).response.response.updatedInput.answers, { A: 'one, two', B: 'yes' })
  const second = events.at(-1).approval
  assert.throws(() => rpc.answer(first.key, 'Answer', ['one', 'yes']))
  rpc.receive({ type: 'control_cancel_request', request_id: 'other' })
  assert.equal(events.at(-1).approval, null)
  assert.throws(() => rpc.answer(second.key, 'Allow once'))
  ask('skip', question)
  rpc.answer(events.at(-1).approval.key, 'Skip')
  assert.equal(calls.at(-1).response.response.behavior, 'deny')
  ask('unexpected', { subtype: 'unsupported' })
  assert.equal(calls.at(-1).response.subtype, 'error')
})

test('A full approval queue refuses the new request and keeps the waiting ones', () => {
  const sent = [], events = [], ends = []
  const stdin = { writable: true, write: (data) => sent.push(JSON.parse(data)) }
  const rpc = claude({ stdin }, { input: 'work' }, (e) => events.push(e), (e) => ends.push(e), parse)
  rpc.receive({ type: 'control_response', response: { request_id: sent[0].request_id, subtype: 'success' } })
  const ask = (i) => rpc.receive({ type: 'control_request', request_id: 'r' + i,
    request: tool('Write', { file_path: i + '.txt', content: 'x' }) })
  for (let i = 0; i < 128; i++) ask(i)
  assert.equal(sent.filter((m) => m.type === 'control_response').length, 0)
  ask(128)
  const refused = sent.at(-1).response
  assert.equal(refused.request_id, 'r128')
  assert.equal(refused.subtype, 'error')
  assert.deepEqual(ends, [])
  const { approval } = events.findLast((e) => e.approval)
  rpc.answer(approval.key, 'Allow once')
  assert.equal(sent.at(-1).response.request_id, 'r0')
  rpc.dispose()
})
test('A long turn and one large line are accepted, but an endless line is not', { timeout: 60000 }, async (t) => {
  for (const [script, status] of [
    [`process.stdin.once('data', (data) => {
      const send = (event) => process.stdout.write(JSON.stringify(event) + '\\n')
      const { request_id } = JSON.parse(String(data))
      send({ type: 'control_response', response: { request_id, subtype: 'success' } })
      for (let i = 0; i < 160; i++) send({ type: 'noise', x: 'x'.repeat(65536) })
      send({ type: 'result', result: 'end' })
    })`, 'done'],
    ["for(let i=0;i<257;i++)process.stdout.write('x'.repeat(1024*1024));setTimeout(()=>{},60000)", 'blocked'],
  ]) {
    const done = Promise.withResolvers()
    const worker = require('../chat.cjs').chat(
      (e) => ['done', 'blocked'].includes(e.status) && done.resolve(e),
      () => require('node:child_process').spawn(process.execPath, ['-e', script]),
      () => ({}),
    )
    t.after(() => worker.prune(new Set()))
    worker.start('large', 'claude', process.cwd(), 'Go')
    const end = await done.promise
    assert.equal(end.status, status, end.error)
    if (status === 'blocked') assert.match(end.error, /too large/)
  }
})
test('A 57 MiB Codex file change keeps the turn and lists the file without its diff', { timeout: 60000 }, async (t) => {
  const script = `
    const send = (event) => process.stdout.write(JSON.stringify(event) + '\\n')
    const file = (id, diff) => send({ method: 'item/completed', params: { threadId: 't', turnId: 'u',
      item: { id, type: 'fileChange', status: 'completed', changes: [{ path: id, diff }] } } })
    require('node:readline').createInterface({ input: process.stdin }).on('line', (line) => {
      const { id, method, params } = JSON.parse(line)
      if (method === 'initialize') {
        if (!params.capabilities.optOutNotificationMethods.includes('turn/diff/updated')) process.exit(1)
        send({ id, result: {} })
      }
      if (method === 'skills/list') send({ id, result: { data: [] } })
      if (method === 'thread/start') send({ id, result: { thread: { id: 't' } } })
      if (method !== 'turn/start') return
      send({ id, result: { turn: { id: 'u' } } })
      file('small.txt', '+ok')
      file('large.txt', '+\\t'.repeat(19 * 1024 * 1024))
      send({ method: 'item/completed', params: { threadId: 't', turnId: 'u', item: { id: 'm', type: 'agentMessage', text: 'Finished' } } })
      send({ method: 'turn/completed', params: { threadId: 't', turn: { id: 'u', status: 'completed' } } })
    })`
  const done = Promise.withResolvers(), events = []
  const worker = require('../chat.cjs').chat(
    (e) => (events.push(e), ['done', 'blocked'].includes(e.status) && done.resolve(e)),
    () => require('node:child_process').spawn(process.execPath, ['-e', script]),
    () => ({}),
  )
  t.after(() => worker.prune(new Set()))
  worker.start('large', 'codex', process.cwd(), 'Go')
  const end = await done.promise
  assert.equal(end.status, 'done', end.error)
  assert.ok(events.some((e) => e.text === 'Finished'))
  assert.deepEqual(events.flatMap((e) => e.work?.changes || []),
    [{ path: 'small.txt', diff: '+ok' }, { path: 'large.txt', diff: '' }])
  assert.ok(JSON.stringify(events).length < 1024 * 1024)
})
