// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { claude, permission } = require('../claude.cjs')
const { parse } = require('../chat.cjs')
const { questions } = require('../prompts.cjs')
const tool = (tool_name, input) => ({ subtype: 'can_use_tool', tool_name, input })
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
    command({ command: 'x'.repeat(33000) }),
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
  assert.throws(() => p.configure({ chat_auto_allow_agents: 'Codex' }))
  assert.throws(() => p.configure({ chat_auto_allow_agents: ['Claude', null] }))
  p.configure({ chat_auto_allow: true, chat_auto_allow_agents: ['Codex'] })
  assert.equal(open().options.chat_auto_allow, true)
  p.configure({ chat_auto_allow: false })
  assert.deepEqual(open().options.chat_auto_allow_agents, ['Codex'])
  p.configure(undefined, true)
  assert.equal(open().options.chat_auto_allow_agents, undefined)
  assert.equal(open().options.chat_auto_allow, undefined)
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
  assert.equal(permission(tool('Write', { content: 'x'.repeat(34000) })), undefined)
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
