// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { profile } = require('../profile.cjs')
const { restoreUsage } = require('../transcript-work.cjs')
const { sharedHistory, switchSettings, switchInput, otherAgent } = require('../agent-switch.cjs')
const { maxPromptLength } = require('../steer.cjs')

test('Switch preview includes the last answer only after completion and excludes private fields', () => {
  const chat = { agent: 'codex', status: 'working', messages: [
    { own: true, body: 'skipped' }, { body: 'A'.repeat(50000) },
    { own: true, body: 'Design', files: ['private'], receipts: [{ answer: 'private' }] },
    { body: 'First' }, { own: true, body: 'Use Rust', steered: true }, { body: 'Plan', work: ['private'] },
    { own: true, body: 'failed' }, { error: true, body: 'private' },
    { own: true, body: 'automatic', automatic: true }, { body: 'tool result' },
    { own: true, body: 'Implement' }, { body: 'Done\n\n![image](flowmux-image:' + 'a'.repeat(32) + '.png)' },
  ] }
  const before = sharedHistory(chat, 'Review')
  assert.equal(before.text, 'User: Design\ncodex: First\nUser: Use Rust\ncodex: Plan')
  assert.equal(before.included, 1)
  assert.equal(before.omitted, 4)
  chat.status = 'done'
  const after = sharedHistory(chat, 'Review')
  assert.equal(after.text, before.text + '\n\nUser: Implement\ncodex: Done')
  assert.equal(sharedHistory(chat, 'Review', '').text, '')
  chat.messages.at(-2).switched = { edited: true }
  assert.equal(sharedHistory(chat, 'Review').text, 'User: Implement\ncodex: Done')
  const max = 'x'.repeat(maxPromptLength)
  assert.equal(sharedHistory(chat, max).text, '')
  assert.equal(switchInput(max, ''), max)
  assert.throws(() => switchInput(max, 'history'))
})

test('Switch settings use the new provider defaults, preserve Plan and never reuse grants', () => {
  const source = { model: 'old', effort: 'max', speed: 'fast', access: 'bypassPermissions', allowedAccess: 'bypassPermissions' }
  const target = switchSettings(source, 'codex')
  assert.equal(target.access, 'full-access')
  assert.equal(target.allowedAccess, undefined)
  assert.ok(!target.model && !target.effort && !target.speed)
  assert.equal(switchSettings({ ...source, plan: true }, 'codex').access, 'workspace')
  assert.equal(switchSettings({ access: 'read-only' }, 'claude').plan, true)
  assert.equal(switchSettings({ access: 'plan' }, 'codex').plan, true)
  assert.equal(switchSettings({ access: 'workspace' }, 'claude').access, 'default')
  assert.equal(otherAgent('gemini'), null)
})

test('Reopened switch history freezes earlier sessions, checkpoints, context and usage', t => {
  const cwd = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'fm-switch-'))
  t.after(() => fs.rmSync(cwd, { recursive: true, force: true }))
  const p = profile(cwd, true)
  const a = { sessionId: 'a', surface: 'tab', provider: 'claude', cwd }
  const b = { ...a, sessionId: 'b', provider: 'codex', previousChat: { key: 'a', end: 2 } }
  const c = { ...a, sessionId: 'c', previousChat: { key: 'b', end: 2 } }
  const add = (s, name, from) => p.remember(s, { prompt: name, answer: name + ' answer',
    switched: from && { from }, checkpoint: name, stats: {
      usage: { input_tokens: 3, output_tokens: 2, cost: 1 },
      context: s === b ? { used: 10, window: 100 } : undefined,
    } })
  add(a, 'Design')
  add(b, 'Implement', 'claude')
  add(c, 'Review', 'codex')
  add({ ...a, surface: 'other' }, 'Independent text')
  const cold = profile(cwd, true)
  const ledger = cold.accountUsage()
  const rows = cold.timeline('c')
  assert.deepEqual(rows.filter(m => m.own).map(m => m.body), ['Design', 'Implement', 'Review'])
  assert.deepEqual(rows.filter(m => m.checkpoint).map(m => m.body), ['Review'])
  assert.throws(() => cold.rewind('c', 'Design'))
  assert.throws(() => cold.rewind('c', 'Review'), /switch/)
  assert.equal(cold.transcript('a')[0].checkpoint, 'Design')
  const chat = {}
  restoreUsage(chat, rows)
  restoreUsage(chat, cold.timeline('c'))
  assert.equal(chat.context, undefined)
  assert.equal(chat.tokens, 15)
  assert.equal(chat.cost, 3)
  assert.deepEqual(cold.accountUsage(), ledger)
  assert.deepEqual(ledger.map(row => [row.provider, row.cost]), [['claude', 3], ['codex', 1]])
  cold.sessions.a.previousChat = { key: 'b', end: 2 }
  assert.throws(() => cold.timeline('c'), /Invalid/)
})
