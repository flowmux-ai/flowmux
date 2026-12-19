// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { menu, catalog, sideQuestion } = require('../chat-commands.cjs')
test('Side questions require the original command boundary and preserve multiline arguments', () => {
  for (const text of ['/sideways', '/btw/a', ' /side why', '/tmp/run', 'x /side'])
    assert.equal(sideQuestion(text), null)
  assert.equal(sideQuestion('/side'), '')
  assert.equal(sideQuestion('/btw  첫 줄\n둘째 줄  '), '첫 줄\n둘째 줄')
})
test('Commands rank exact, prefix and contains matches, preserving built-in ownership', () => {
  const list = catalog([
    { name: 'other:clear' },
    { name: 'clear', builtin: true },
    { name: 'clearer' },
    { name: 'clearer' },
    { name: 'a/b' },
    { name: 'side' },
    { name: 'btw' },
    null,
  ])
  assert.deepEqual(
    menu('/Clear', list, 'Claude').entries.map((e) => e.name),
    ['clear', 'clearer', 'other:clear'],
  )
  assert.equal(menu('/side ', list, 'Claude').title, '/side question')
  assert.equal(menu('/tmp/dir', list), undefined)
  assert.equal(menu('/missing', list).keys, 'Send as a message')
  assert.equal(menu('/btw test', list), undefined)
  assert.equal(menu('/btw', list).entries[0].owner, 'Flowmux')
})
test('Side questions belong to Claude and Codex chats only, as in GTK', () => {
  const names = (agent) => menu('/', [], 'Gemini', agent).entries.map((c) => c.name)
  assert.deepEqual(names('gemini'), ['clear'])
  assert.deepEqual(names('codex'), ['clear', 'side', 'btw'])
  assert.equal(sideQuestion('/side why', 'opencode'), null)
  assert.equal(sideQuestion('/side why', 'claude'), 'why')
})
