// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const {
  expand,
  replace,
  quote,
  change,
  peers,
  assignments,
  retryMessage,
} = require('../composer.cjs')

test('Retry keeps accepted steers and images without copying answers, decisions or other turns', () => {
  const rows = [
    { own: true, body: 'Earlier turn' },
    { own: true, body: ' Primary ', files: ['first'] },
    { body: 'Partial reply', receipts: [{ label: 'Deny' }] },
    { own: true, steered: true, body: ' Follow-up ', files: ['second'] },
    { body: 'Interrupted' },
    { own: true, body: 'Later turn' },
  ]
  assert.deepEqual(retryMessage(rows, 4), {
    prompt: 'Primary\n\nFollow-up',
    files: ['first', 'second'],
  })
  assert.equal(retryMessage(rows.slice(2), 2), undefined)
  assert.equal(retryMessage([{ own: true, automatic: true, body: 'System turn' }], 0), undefined)
})

test('Quote in Reply keeps the draft, caret, blank lines and pasted text on either side', () => {
  const middle = quote({ draft: '앞뒤' }, 1, '한글\r\n\r\n  > nested   \n')
  assert.equal(middle.draft, '앞\n> 한글\n> \n>   > nested\n\n뒤')
  assert.equal(middle.caret, middle.draft.length - 1)
  assert.equal(quote({ draft: 'a\nb' }, 2, 'x').draft, 'a\n> x\n\nb')
  const folded = replace({ draft: '뒤' }, 0, 0, '내용\n2', true)
  assert.equal(expand(quote(folded, 0, '먼저')), '> 먼저\n\n내용\n2뒤')
  assert.equal(expand(quote(folded, 1, '나중')), '내용\n2\n> 나중\n\n뒤')
})

test('folds preserve graphemes, selection edits, duplicate previews and text order', () => {
  const first = '👩‍💻'.repeat(32)
  const left = first + 'more\n123'
  const right = first + 'more\n456'
  const a = replace({ draft: 'ab' }, 1, 1, left, true)
  assert.equal(a.draft, 'a⟦' + first + ' …⟧b')
  const b = replace(a, a.caret, a.caret, right, true)
  assert.equal(expand(b), 'a' + left + right + 'b')
  assert.equal(expand(b, 2, 4), left)
  assert.equal(
    expand(change(b, b.draft.slice(0, a.caret - 1) + b.draft.slice(a.caret), a.caret - 1)),
    'a' + right + 'b',
  )
  assert.equal(expand(change(b, '++' + b.draft, 2)), '++a' + left + right + 'b')
  assert.equal(expand(replace(b, 2, b.caret - 2, 'plain')), 'aplainb')
})
test('assignments are unique, reject missing peers, and keep file paths and email local', () => {
  const tabs = ['12345678', 'aabbccdd', '11223344'].map((id) => ({
    t: { id, kind: { agent: 'codex' } },
    w: { name: 'Test' },
  }))
  const dest = peers(tabs, '11223344')
  const both = '@codex-12345678, @codex-aabbccdd @codex-12345678'
  assert.equal(assignments(both, dest).size, 2)
  assert.equal(assignments('me@codex-12345678 @codex-aabbccdd/file', dest).size, 0)
  assert.throws(() => assignments(both, dest.slice(1)))
  assert.throws(() => assignments('@codex-11223344 hello', dest))
  assert.throws(() => assignments(both, [...dest, dest[0]]))
  const lines = ['@codex-12345678 build', '@codex-aabbccdd test']
  assert.deepEqual([...assignments(lines.join('\n'), dest, true).values()], lines)
})
test('assignments reach every agent a chat or terminal can run', () => {
  const agents = ['codex', 'claude', 'gemini', 'opencode', 'agy', 'cline']
  const dest = peers(
    agents.map((agent, i) => ({ t: { id: '1234567' + i, kind: { agent } }, w: { name: 'Test' } })),
    'aabbccdd',
  )
  const lines = agents.map((agent, i) => `@${agent}-1234567${i} task ${i}`)
  assert.equal(assignments(lines.join(' '), dest).size, 6)
  assert.deepEqual([...assignments(lines.join('\n'), dest, true).values()], lines)
})
