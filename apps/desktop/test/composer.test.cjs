// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { expand, replace, change, peers, assignments } = require('../composer.cjs')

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
