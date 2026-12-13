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
async function desktop(t) {
  // PowerShell emits the long form even when TEMP uses an 8.3 alias.
  const folder = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-restore-')))
  let host,
    closed = false,
    state,
    error,
    output = ''
  const launch = async (layout, expectError = false) => {
    closed = false
    state = null
    error = null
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
      {
        ...process.env,
        ...(process.platform === 'win32' ? {} : { PATH: folder + ':' + process.env.PATH }),
        FLOWMUX_DESKTOP_LAYOUT: layout,
      },
    )
    await until(() => state, expectError)
    return error
  }
  const until = async (fn, expectError = false) => {
    for (let i = 0; i < 400; i++) {
      if (error && !expectError) throw Error(error)
      if (fn()) return
      await delay(25)
    }
    throw Error('Timeout ' + fn + ' last output ' + JSON.stringify(output.slice(-500)))
  }
  t.after(async () => {
    host?.close()
    if (host) await until(() => closed, true)
    await fs.rm(folder, { recursive: true, force: true, maxRetries: 5 })
  })
  async function restart() {
    const saved = profile(folder, true, {})
    saved.update(state)
    saved.finish({ isDestroyed: () => true })
    const previous = state
    host.close()
    await until(() => closed)
    await launch(profile(folder, true, {}).layoutFile)
    assert.deepEqual(state.spaces, previous.spaces)
    assert.equal(state.current, previous.current)
  }
  return {
    folder,
    launch,
    restart,
    until,
    send: (msg) => host.send(msg),
    get state() {
      return state
    },
    get output() {
      return output
    },
  }
}
test('Relaunch restores layout, paths, tools and titles with fresh shells', async (t) => {
  const app = await desktop(t)
  const sub = path.join(app.folder, 'next')
  await fs.mkdir(sub)
  await app.launch()
  const w = app.state.spaces[0],
    id = w.root.content.active
  if (process.platform === 'win32') {
    await app.until(() => app.output.includes(']9;9;'))
    app.send({ op: 'input', id, data: 'cd next\r' })
    await app.until(() => app.output.toLowerCase().includes(']9;9;' + sub.toLowerCase()))
  }
  app.send({ op: 'directory', id, cwd: sub })
  app.send({ op: 'rename', id, title: '새 작업' })
  app.send({ op: 'surface', pane: w.focus, kind: 'browser', value: 'about:blank' })
  app.send({ op: 'surface', pane: w.focus, kind: 'chat', value: 'codex' })
  await app.until(() => app.state.spaces[0].root.content.surfaces.length === 3)
  assert.equal(Object.keys(app.state.pids).length, 1)
  app.send({ op: 'split', pane: w.focus, direction: 'horizontal' })
  await app.until(() => app.state.spaces[0].root.kind === 'split')
  const previous = app.state
  await app.restart()
  assert.equal(Object.keys(app.state.pids).length, 2)
  assert.notEqual(app.state.pids[id], previous.pids[id])
  const first = app.state.spaces[0].root.first.content.surfaces[0]
  assert.equal(first.title, '새 작업')
  assert.equal(first.kind.cwd, sub)
})
test('A browser-only workspace keeps its project through a 129-tab restart', async (t) => {
  const app = await desktop(t)
  const project = path.join(app.folder, 'project')
  await fs.mkdir(project)
  await app.launch()
  app.send({ op: 'launch', cwd: project })
  await app.until(() => app.state.spaces.length === 2)
  const pane = app.state.spaces[1].focus
  const tabs = () => app.state.spaces[1].root.content.surfaces
  const terminal = tabs()[0].id
  for (let i = 0; i < 128; i++)
    app.send({ op: 'surface', pane, kind: 'browser', value: 'about:blank' })
  app.send({ op: 'close', id: terminal })
  await app.until(() => tabs().length === 128 && tabs().every((t) => t.kind.type === 'browser'))
  await app.restart()
  app.send({ op: 'surface', pane, kind: 'chat', value: 'codex' })
  await app.until(() => tabs().length === 129)
  assert.equal(tabs().at(-1).kind.cwd, project)
  app.send({ op: 'activate', id: tabs()[0].id })
  app.send({ op: 'new', pane })
  await app.until(() => tabs().length === 130)
  assert.equal(tabs().at(-1).kind.cwd, project)
})
test('Oversized layout writes keep the last restorable snapshot', async (t) => {
  const app = await desktop(t)
  const p = profile(app.folder, true, {})
  const file = path.join(app.folder, 'layout.json')
  const finish = () => p.finish({ isDestroyed: () => true })
  p.update({ spaces: [{ name: 'original' }] })
  finish()
  const original = await fs.readFile(file, 'utf8')
  p.update({ spaces: [{ name: '한'.repeat(3 * 1024 * 1024) }] })
  assert.throws(finish, /8 MiB/)
  assert.equal(await fs.readFile(file, 'utf8'), original)
})
test('A failed restore preserves the original layout before starting a fresh shell', async (t) => {
  const app = await desktop(t)
  const layout = path.join(app.folder, 'layout.json')
  await fs.writeFile(layout, '{incomplete')
  assert.match(await app.launch(layout, true), /Could not restore layout/)
  const backup = (await fs.readdir(app.folder)).find((f) => f.startsWith('layout.unrestored-'))
  assert.equal(await fs.readFile(path.join(app.folder, backup), 'utf8'), '{incomplete')
  assert.equal(Object.keys(app.state.pids).length, 1)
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
test(
  'SSH exits to a disconnected tab and reconnects on request across restarts',
  { skip: process.platform === 'win32' },
  async (t) => {
    const app = await desktop(t)
    // Isolated ssh stand-in. Do not contact a network host in CI.
    await fs.writeFile(
      path.join(app.folder, 'ssh'),
      '#!/bin/sh\n[ "$1" = -- ] && [ "$2" = fm-loopback ] || exit 2\necho CONNECTED >> attempts\nread line\n',
      { mode: 0o700 },
    )
    await app.launch()
    app.send({ op: 'launch', program: 'ssh:fm-loopback' })
    await app.until(() => app.state.spaces.length === 2)
    const id = app.state.spaces[1].root.content.active
    const attempts = () => fs.readFile(path.join(app.folder, 'attempts'), 'utf8')
    assert.equal(app.state.ssh[id], 'fm-loopback')
    const first = app.state.pids[id]
    assert.ok(first)
    app.send({ op: 'input', id, data: 'exit\r' })
    await app.until(() => !app.state.pids[id])
    await app.restart()
    assert.equal(app.state.ssh[id], 'fm-loopback')
    assert.ok(!app.state.pids[id])
    assert.equal(await attempts(), 'CONNECTED\n')
    app.send({ op: 'reconnectSsh', id })
    await app.until(() => app.state.pids[id])
    assert.notEqual(app.state.pids[id], first)
    app.send({ op: 'input', id, data: 'exit\r' })
    await app.until(() => !app.state.pids[id])
    assert.equal(await attempts(), 'CONNECTED\nCONNECTED\n')
    app.send({ op: 'close', id })
    await app.until(() => app.state.spaces.length === 1)
    assert.ok(!app.state.ssh)
  },
)
