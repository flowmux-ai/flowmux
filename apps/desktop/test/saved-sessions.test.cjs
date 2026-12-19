// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { EventEmitter } = require('node:events')
const { historyPanels } = require('../session-history.cjs')
const { profile } = require('../profile.cjs')

test('An imported terminal resumes in a terminal using the stored provider and directory', async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'fm-imported-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 }))
  const settings = profile(root, true)
  const provider = 'opencode',
    sessionId = 'ses_original'
  settings.sessions[sessionId] = { provider, sessionId, cwd: root, terminal: true }
  const panel = historyPanels(settings, root)
  const sender = new EventEmitter()
  const { rows } = await panel(sender, { action: 'list' })
  assert.equal(rows[0].terminal, true)
  const q = { provider, sessionId, cwd: '/ignored', yolo: true, pane: 'selected' }
  await assert.rejects(panel(sender, { ...q, action: 'chat' }), /terminal/)
  const sent = []
  await panel(sender, { ...q, action: 'terminal' }, { send: (event) => sent.push(event) })
  assert.deepEqual(sent, [
    { op: 'resumeSession', provider, session: sessionId, cwd: root, pane: 'selected', yolo: false },
  ])
})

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

test('Equal session IDs from different agents keep their previews, turns and forks separate', async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'fm-same-id-'))
  const sender = new EventEmitter()
  t.after(() => {
    sender.emit('destroyed')
    fs.rmSync(root, { recursive: true, force: true })
  })
  const p = profile(root, true)
  const sessionId = 'shared'
  for (const provider of ['gemini', 'claude']) {
    p.remember(
      { provider, sessionId, surface: provider, cwd: root },
      { prompt: provider + ' question', answer: provider + ' answer', checkpoint: 'first' },
    )
  }
  const restored = profile(root, true)
  const panel = historyPanels(restored, root)
  const { rows } = await panel(sender, { action: 'list' })
  assert.equal(rows.length, 2)
  for (const row of rows) {
    const { provider } = row
    assert.equal(row.title, provider + ' question')
    const { preview } = await panel(sender, { ...row, action: 'preview' })
    assert.equal(preview, 'You\n' + row.title + '\n\n' + provider + '\n' + provider + ' answer')
    assert.equal((await panel(sender, { ...row, action: 'chat' })).surface, provider)
  }
  assert.equal(restored.transcript(sessionId)[0].body, 'gemini question')
  restored.remember({ provider: 'claude', sessionId: 'child', parentId: sessionId })
  assert.equal(restored.transcript('child')[0].body, 'claude question')
})

test('A transcript left behind by the session limit cannot become a different agent’s preview', (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'fm-expired-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const p = profile(root, true)
  const sessionId = 'same'
  p.remember({ sessionId, provider: 'gemini', updated: 1 }, { prompt: 'private', answer: 'old' })
  for (let i = 0; i < 100; i++)
    p.remember({ sessionId: 'new' + i, provider: 'gemini', updated: i + 2 })
  assert.equal(p.sessions[sessionId], undefined)
  const chat = { sessionId, provider: 'agy', updated: 200 }
  p.remember(chat)
  assert.equal(p.chatSummaries('agy')[0].title, sessionId)
  p.remember(chat, { prompt: 'fresh', answer: 'ok' })
  assert.deepEqual(p.transcript(p.sessionKey('agy', sessionId)).map((m) => m.body), ['fresh', 'ok'])
})
