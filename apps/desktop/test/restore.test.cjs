// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const path = require('node:path'),
  fs = require('node:fs/promises'),
  os = require('node:os')
const { setTimeout: delay } = require('node:timers/promises')
const { connect } = require('../transport.cjs')
const { profile } = require('../profile.cjs')
test('Bookmarks survive restart in one profile, deduplicate by URL and retain newest first', async (t) => {
  const folder = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-marks-'))
  t.after(() => fs.rm(folder, { recursive: true, force: true }))
  const p = profile(folder, true, {})
  const url = 'https://example.org/a?b=1#c'
  const other = { url: 'https://example.org/d', title: 'another' }
  p.bookmarks({ url, title: 'first' })
  p.bookmarks(other)
  p.bookmarks({ url, title: 'new' })
  const second = profile(folder, true, {})
  assert.deepEqual(second.bookmarks(), [{ url, title: 'new' }, other])
  assert.deepEqual(second.bookmarks({ url, remove: true }), [other])
  assert.deepEqual(p.bookmarks(), [other])
})
test('A historical fork retains only the selected exchange and its predecessors after reopen', async (t) => {
  const folder = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-through-'))
  t.after(() => fs.rm(folder, { recursive: true, force: true }))
  const p = profile(folder, true, {})
  const root = { sessionId: 'parent', provider: 'codex', surface: 'source' }
  for (let i = 0; i < 3; i++)
    p.remember(root, { prompt: 'Q' + i, answer: 'A' + i, checkpoint: 'turn-' + i })
  assert.throws(() => p.transcript('parent', 'unknown'))
  p.remember(
    { sessionId: 'branch', parentId: 'parent', provider: 'codex', forkAt: 'turn-1' },
    undefined,
    p.transcript('parent', 'turn-1'),
  )
  const restored = profile(folder, true, {})
  assert.equal(restored.transcript('parent').length, 6)
  assert.deepEqual(
    restored.transcript('branch').map((m) => m.body),
    ['Q0', 'A0', 'Q1', 'A1'],
  )
  assert.equal(restored.transcript('branch')[2].checkpoint, 'turn-1')
})
test('Opting out discards old scrollback and keeps unrelated options', async (t) => {
  const folder = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-profile-'))
  t.after(() => fs.rm(folder, { recursive: true, force: true }))
  const p = profile(folder, true, {})
  p.remember(
    { sessionId: 'root', surface: 'one', provider: 'codex' },
    { prompt: 'first', answer: 'original' },
  )
  p.remember({ sessionId: 'child', parentId: 'root', provider: 'codex' })
  p.remember(
    { sessionId: 'child', surface: 'two', provider: 'codex' },
    { prompt: 'second', answer: 'fork only' },
  )
  assert.equal(p.sessions.child.parentId, 'root')
  assert.equal(p.sessions.root.surface, 'one')
  assert.deepEqual(
    p.transcript('child').map((m) => m.body),
    ['first', 'original', 'second', 'fork only'],
  )
  assert.equal(p.transcript('root').length, 2)
  p.snapshot({ id: 'saved' })
  assert.equal(profile(folder, true, {}).history.id, 'saved')
  p.configure({ restore_terminal_scrollback: false, native_setting: 'kept' })
  p.snapshot({ id: 'ignored' })
  await assert.rejects(fs.stat(path.join(folder, 'history.json')), { code: 'ENOENT' })
  const restored = profile(folder, true, {})
  assert.deepEqual(restored.history, {})
  assert.equal(restored.options.native_setting, 'kept')
})
test('Relaunch restores layout, paths, tools and titles with fresh shells', async (t) => {
  const folder = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-restore-'))
  const sub = path.join(folder, 'next')
  await fs.mkdir(sub)
  let host,
    closed = false,
    state,
    error,
    output = ''
  const launch = (env) => {
    closed = false
    state = null
    host = connect(
      folder,
      (event) => {
        if (event.bytes) {
          output += Buffer.from(event.bytes).toString()
          host.send({ op: 'ack', id: event.id })
        }
        if (event.spaces) state = event
        if (event.error) error = event.error
      },
      () => {
        closed = true
      },
      env,
    )
  }
  const until = async (fn) => {
    for (let i = 0; i < 400; i++) {
      if (error) throw Error(error)
      if (fn()) return
      await delay(25)
    }
    throw Error('Timeout ' + fn)
  }
  t.after(async () => {
    host.close()
    await until(() => closed)
    await fs.rm(folder, { recursive: true, force: true, maxRetries: 5 })
  })
  launch(process.env)
  await until(() => state)
  const w = state.spaces[0],
    id = w.root.content.active
  if (process.platform === 'win32') {
    await until(() => output.includes(']9;9;'))
    host.send({ op: 'input', id, data: 'cd next\r' })
    await until(() => output.toLowerCase().includes(']9;9;' + sub.toLowerCase()))
  }
  host.send({ op: 'directory', id, cwd: sub })
  host.send({ op: 'rename', id, title: '새 작업' })
  host.send({ op: 'surface', pane: w.focus, kind: 'browser', value: 'about:blank' })
  host.send({ op: 'surface', pane: w.focus, kind: 'chat', value: 'codex' })
  await until(() => state.spaces[0].root.content.surfaces.length === 3)
  assert.equal(Object.keys(state.pids).length, 1)
  host.send({ op: 'split', pane: w.focus, direction: 'horizontal' })
  await until(() => state.spaces[0].root.kind === 'split')
  const saved = profile(folder, true, {})
  saved.update(state)
  saved.finish({ isDestroyed: () => true })
  const previous = state
  host.close()
  await until(() => closed)
  const config = profile(folder, true, {})
  launch({ ...process.env, FLOWMUX_DESKTOP_LAYOUT: config.layoutFile })
  await until(() => state)
  assert.deepEqual(state.spaces, previous.spaces)
  assert.equal(state.current, previous.current)
  assert.equal(Object.keys(state.pids).length, 2)
  assert.notEqual(state.pids[id], previous.pids[id])
  const first = state.spaces[0].root.first.content.surfaces[0]
  assert.equal(first.title, '새 작업')
  assert.equal(first.kind.cwd, sub)
})
test('A fork includes every steer in its own exchange and excludes later prompts', async (t) => {
  const folder = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-steer-'))
  t.after(() => fs.rm(folder, { recursive: true, force: true }))
  const p = profile(folder, true, {})
  const root = { sessionId: 'parent', provider: 'codex', surface: 'source' }
  p.remember(root, {
    prompt: 'Q',
    answer: 'first\n\nsecond',
    parts: ['first', 'second'],
    steers: [
      { after: 0, prompt: 'early' },
      { after: 1, prompt: 'mid' },
    ],
    checkpoint: 'cp',
  })
  p.remember(root, { prompt: 'next', answer: 'last', checkpoint: 'later' })
  const rows = p.transcript('parent', 'cp')
  p.remember(
    { sessionId: 'branch', parentId: 'parent', provider: 'codex', forkAt: 'cp' },
    undefined,
    rows,
  )
  const reopened = profile(folder, true, {}).transcript('branch')
  assert.deepEqual(
    reopened.map((m) => m.body),
    ['Q', 'early', 'first', 'mid', 'second'],
  )
  assert.deepEqual(
    reopened.filter((m) => m.steered).map((m) => m.body),
    ['early', 'mid'],
  )
  assert.equal(reopened.filter((m) => m.checkpoint).length, 1)
})
