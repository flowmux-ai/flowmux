// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { kinds, level, suppressed, osc99, chatTask, terminalTransition } = require('../notifications.cjs')

test('Chat notifications identify the submitted task without later lines, steering or drafts', () => {
  const task = '한글 🛠'.repeat(60)
  const chat = { draft: 'draft', queue: ['pending'], messages: [
    { own: true, body: 'old task' },
    { own: true, body: task + '\nprivate' },
    { own: true, steered: true, body: 'steering' },
    { body: 'finished' },
  ] }
  assert.equal(chatTask(chat, 'finished'), Array.from(task).slice(0, 160).join(''))
  chat.messages = [{ own: true, body: 'Check the docs\r\nprivate' }]
  assert.equal(chatTask(chat), 'Check the docs')
  chat.messages = [{ own: true, body: '' }]
  assert.equal(chatTask(chat, 'Image updated'), 'Image updated')
})

test('Screen-only notifications retain the last active task through an approval, for one turn only', () => {
  const turns = new Map()
  const post = (status, progress) =>
    terminalTransition(turns, { presence: 'a', name: 'codex', pid: 1, status, progress })
  post('working', 'Starting')
  post('working', 'Checking files (2s • esc to interrupt)')
  post('blocked')
  post('working', 'Working (3s • esc to interrupt)')
  assert.equal(post('done'), 'turn_completed')
  assert.equal(turns.get('a').task, 'Checking files')
  post('working')
  post('done')
  assert.equal(turns.get('a').task, undefined)
})

test('Terminal activity notifies once per transition and never replays a previous session', () => {
  const turns = new Map()
  const post = (status, pid = 10, sessionId) =>
    terminalTransition(turns, { presence: 'a', name: 'codex', pid, sessionId, status })
  assert.equal(post('done'), undefined)
  assert.equal(post('working'), undefined)
  assert.equal(post('blocked'), 'needs_input')
  assert.equal(post('blocked'), undefined)
  assert.equal(post('unknown'), undefined)
  assert.equal(post('done'), 'turn_completed')
  assert.equal(post('done'), undefined)
  post('working')
  assert.equal(post('done', 20), undefined)
  post('working', 20)
  assert.equal(post('done', 20, 'next'), undefined)
  terminalTransition(turns, { presence: 'a' })
  assert.equal(turns.size, 0)
})

test('Levels follow the GTK infer_level wording and map to inbox filters', () => {
  assert.equal(level('Build complete'), 'info')
  assert.equal(level('Tests FAILED'), 'error')
  assert.equal(level('Claude is waiting for your input'), 'needs_input')
  assert.equal(level('Codex · needs approval'), 'needs_input')
  for (const name of ['info', 'turn_completed', 'needs_input', 'error']) assert.ok(kinds[name])
  assert.equal(kinds.needs_input, 'Input request')
})

test('A focused source hides only notifications that do not need the user', () => {
  assert.equal(suppressed('info', true), true)
  assert.equal(suppressed('turn_completed', true), true)
  assert.equal(suppressed('needs_input', true), false)
  assert.equal(suppressed('error', true), false)
  assert.equal(suppressed('info', false), false)
})

test('OSC 99 drops its option field', () => {
  assert.equal(osc99('urgency=critical;Claude is waiting'), 'Claude is waiting')
  assert.equal(osc99(';done'), 'done')
  assert.equal(osc99('done'), 'done')
})
