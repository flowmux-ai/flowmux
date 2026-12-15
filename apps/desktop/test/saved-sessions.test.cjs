// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { EventEmitter } = require('node:events')
const { historyPanels } = require('../session-history.cjs')
const { profile } = require('../profile.cjs')

test('Antigravity filter finds a saved agy chat and preserves its resume identity', async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'fm-agy-'))
  const settings = profile(root, true)
  const chat = { provider: 'agy', sessionId: 'saved', cwd: root, title: 'Saved plan' }
  settings.sessions.saved = chat
  settings.sessions.other = { ...chat, sessionId: 'other', provider: 'gemini' }
  const panel = historyPanels(settings, root)
  const sender = new EventEmitter()
  t.after(() => {
    sender.emit('destroyed')
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 })
  })
  const { rows } = await panel(sender, { action: 'list', provider: 'antigravity' })
  assert.deepEqual(
    rows.map((r) => r.sessionId),
    ['saved'],
  )
  assert.equal(await panel(sender, { ...rows[0], action: 'chat' }), chat)
})
