// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { claude, permission } = require('../claude.cjs')
const { parse } = require('../chat.cjs')
const { questions } = require('../prompts.cjs')
const tool = (tool_name, input) => ({ subtype: 'can_use_tool', tool_name, input })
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
