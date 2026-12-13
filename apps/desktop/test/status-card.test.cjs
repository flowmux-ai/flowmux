// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { displayedCodexSession } = require('../scrollback.cjs')

test('Only an unambiguous Codex status card can suggest a session ID', () => {
  const id = 'abcde000-aaaa-4444-8000-000000000001'
  const card = '│ Model: GPT │\n│ Directory: /dev │\n│ Session: ' + id + ' │'
  const short = 'Collaboration mode: Default\nSession: ' + id
  assert.equal(displayedCodexSession(card), id)
  assert.equal(displayedCodexSession(short), id)
  assert.equal(displayedCodexSession(card + '\n' + short), id)
  for (const screen of [
    'Session: ' + id,
    'Directory: home\nSession: ' + id,
    card.replace('Directory:', 'Path:'),
    card.replace(id, 'not-a-uuid'),
    card.replace('Session:', '\nSession:'),
    card + '\n' + short.replace('abcde', '00000'),
  ])
    assert.equal(displayedCodexSession(screen), undefined)
})
