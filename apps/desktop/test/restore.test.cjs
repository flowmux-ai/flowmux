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
  assert.throws(() => p.rewind('parent', 'unknown'))
  assert.throws(() => p.rewind('parent'))
  assert.deepEqual(p.rewind('parent', 'turn-0'), {
    rows: [],
    at: undefined,
    draft: 'Q0',
    files: [],
  })
  const plan = p.rewind('parent', 'turn-2')
  assert.equal(plan.draft, 'Q2')
  assert.equal(plan.at, 'turn-1')
  assert.deepEqual(plan.rows, p.transcript('parent', 'turn-1'))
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
  // Startup can fail after opening the profile but before receiving any layout.
  const retry = profile(folder, true, {})
  assert.equal(retry.history.id, 'saved')
  retry.historyApplied()
  assert.deepEqual(profile(folder, true, {}).history, {})
  const closing = profile(folder, true, {})
  closing.snapshot({ id: 'newer' })
  closing.historyApplied()
  assert.equal(profile(folder, true, {}).history.id, 'newer')
  p.snapshot({ id: 'saved' })
  p.configure({ restore_terminal_scrollback: false, native_setting: 'kept' })
  p.snapshot({ id: 'ignored' })
  await assert.rejects(fs.stat(path.join(folder, 'history.json')), { code: 'ENOENT' })
  const restored = profile(folder, true, {})
  assert.deepEqual(restored.history, {})
  assert.equal(restored.options.native_setting, 'kept')
})
async function desktop(t, workingDirectory, env = {}) {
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
      workingDirectory ?? folder,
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
        ...env,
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
  async function restart(importedLayout) {
    const saved = profile(folder, true, {})
    saved.update(state)
    saved.finish({ isDestroyed: () => true })
    const previous = state
    host.close()
    await until(() => closed)
    if (importedLayout) return launch(importedLayout)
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
const extended = '한글 입력 ████████ café 字 🐈 ₽ ◀ ❯ ✓ ▉ ▄ ┌'
async function roundTrip(app, text) {
  await app.launch()
  const id = app.state.spaces[0].root.content.active
  const windows = process.platform === 'win32'
  if (windows) await app.until(() => app.output.includes(']9;9;'))
  // Let the interactive line editor take over after the first OSC prompt.
  if (windows) await delay(900)
  const data = windows
    ? `[IO.File]::WriteAllBytes("$PWD/utf8.txt",[Text.Encoding]::UTF8.GetBytes('${text}')); Write-Host ('FM'+'UTF8:'+'${text}')\r`
    : `printf '%s' '${text}' > utf8.txt; printf 'FM%s:%s\\n' UTF8 '${text}'\r`
  app.send({ op: 'input', id, data })
  const file = path.join(app.folder, 'utf8.txt')
  await app.until(
    () => app.output.includes('FMUTF8:') && app.output.split('FMUTF8:').at(-1).includes('\n'),
  )
  assert.equal(await fs.readFile(file, 'utf8'), text)
  assert(app.output.includes('FMUTF8:' + text), JSON.stringify(app.output.slice(-300)))
  return id
}
test('The default shell preserves Korean, CJK and accented input through its real PTY', async (t) => {
  const app = await desktop(t)
  await roundTrip(
    app,
    process.env.FLOWMUX_TEST_UTF8 === 'extended' ? extended : '한글 입력 café 字',
  )
})
// The prompt reports its folder through OSC 9;9. An OEM-encoded write would
// replace Korean with '?', and the host would never track the folder.
async function reportsLocation(t, env) {
  const app = await desktop(t, undefined, env)
  const dir = path.join(app.folder, "작업 [x]'q' #%23")
  await fs.mkdir(dir)
  await app.launch()
  const id = app.state.spaces[0].root.content.active
  await app.until(() => app.output.includes(']9;9;'))
  await delay(900)
  const start = app.output.length
  const data = "Set-Location -LiteralPath '" + dir.replaceAll("'", "''") + "'\r"
  app.send({ op: 'input', id, data })
  await app.until(() =>
    app.output.slice(start).toLowerCase().includes(']9;9;' + dir.toLowerCase()),
  )
}
test(
  'PowerShell reports a Korean and bracketed folder through OSC 9;9',
  { skip: process.platform !== 'win32' },
  async (t) => {
    await reportsLocation(t)
    await reportsLocation(t, {
      FLOWMUX_DESKTOP_SHELL: path.join(
        process.env.SystemRoot || 'C:\\Windows',
        'System32',
        'WindowsPowerShell',
        'v1.0',
        'powershell.exe',
      ),
    })
  },
)
test(
  'Windows PowerShell 5.1 keeps extended input, PSReadLine editing and resize',
  {
    skip: process.platform !== 'win32',
  },
  async (t) => {
    const app = await desktop(t, undefined, {
      FLOWMUX_DESKTOP_SHELL: path.join(
        process.env.SystemRoot,
        'System32',
        'WindowsPowerShell',
        'v1.0',
        'powershell.exe',
      ),
    })
    const id = await roundTrip(app, extended)
    const type = (data) => app.send({ op: 'input', id, data })
    app.send({ op: 'resize', id, cols: 113, rows: 33 })
    await fs.writeFile(path.join(app.folder, 'fm-complete.txt'), 'completion')
    type(
      "Write-Host ('FM'+'VERSION:'+$PSVersionTable.PSVersion.ToString(2)+':'+(Get-Module PSReadLine).Name+':'+[Console]::WindowWidth)\r",
    )
    await app.until(() => app.output.includes('FMVERSION:5.1:PSReadLine:113'))
    // Recall and cancel the test command without executing anything from history.
    const start = app.output.length
    type('\x1b[A')
    await app.until(() => app.output.slice(start).includes('PSVersionTable'))
    const recalled = app.output.length
    type('\x03')
    await app.until(() => app.output.slice(recalled).includes(']9;9;'))
    type('Write-Output .\\fm-comple\t')
    await app.until(() => app.output.slice(start).includes('fm-complete.txt'))
    type('\r')
    await app.until(() => app.output.slice(start).split('fm-complete.txt').length >= 3)
  },
)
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
test('OpenSSH keeps options across restart and connects only on explicit request', async (t) => {
  const app = await desktop(t)
  const local = await require('./ssh-loopback.cjs')(app.folder)
  t.after(local.close)
  await app.launch()
  app.send({ op: 'launch', name: 'SSH test', ssh: local.ssh })
  await app.until(() => app.state.spaces.length === 2)
  const space = app.state.spaces[1]
  assert.equal(space.name, 'SSH test')
  const id = space.root.content.active
  for (const n of [1, 2]) {
    if (n === 2) {
      await app.restart()
      assert.ok(!app.state.pids[id])
      assert.equal(local.attempts.length, 1)
      app.send({ op: 'reconnectSsh', id })
    }
    await app.until(() => local.attempts.length === n)
    assert.ok(app.state.pids[id])
    assert.deepEqual(app.state.ssh[id], { ...local.ssh, identity_file: null })
    assert.match(local.attempts[n - 1].banner, /^SSH-2\.0-OpenSSH/)
    local.attempts[n - 1].socket.destroy()
    await app.until(() => !app.state.pids[id])
  }
  app.send({ op: 'close', id })
  await app.until(() => app.state.spaces.length === 1)
  assert.ok(!app.state.ssh)
})
test('SSH tabs and splits inherit the remote directory without changing the local project', async (t) => {
  const app = await desktop(t)
  const local = await require('./ssh-loopback.cjs')(app.folder)
  t.after(local.close)
  await app.launch()
  app.send({ op: 'launch', ssh: local.ssh })
  await app.until(() => local.attempts.length === 1)
  const space = () => app.state.spaces[1]
  const pane = space().focus
  const id = space().root.content.active
  const cwd = "/srv/team's 작업"
  app.send({ op: 'directory', id, cwd, remote_only: true })
  app.send({ op: 'new', pane })
  await app.until(() => local.attempts.length === 2)
  const second = space().root.content.active
  assert.notEqual(second, id)
  assert.equal(app.state.ssh[second].cwd, cwd)
  assert.equal(space().cwd, app.folder)
  app.send({ op: 'split', pane, direction: 'vertical' })
  await app.until(() => local.attempts.length === 3)
  const third = space().root.second.content.active
  assert.deepEqual(app.state.ssh[third], app.state.ssh[second])
  assert.equal(new Set([id, second, third].map((s) => app.state.pids[s])).size, 3)
  app.send({ op: 'surface', pane, kind: 'browser', value: 'about:blank' })
  for (const tab of [id, second, third]) app.send({ op: 'close', id: tab })
  await app.until(() => !app.state.ssh)
  await app.restart()
  assert.equal(local.attempts.length, 3)
  app.send({ op: 'new', pane })
  await app.until(() => local.attempts.length === 4)
  const fourth = space().root.content.active
  assert.equal(app.state.ssh[fourth].cwd, local.ssh.cwd)
  const localPane = app.state.spaces[0].focus
  app.send({ op: 'new', pane: localPane })
  await app.until(() => app.state.spaces[0].root.content.surfaces.length === 2)
  assert.deepEqual(Object.keys(app.state.ssh), [fourth])
})

// The tmux session needs the Linux server; macOS covers SSH through the ports UI test.
if (process.env.FLOWMUX_TEST_SSHD && process.platform !== 'darwin')
  test('OpenSSH authenticates and tmux preserves the shell across host restart', async (t) => {
    // WSL's relay may keep its Windows working directory open after the
    // proxy exits. Keep it separate from the disposable profile and keys.
    const app = await desktop(t, process.platform === 'win32' ? process.cwd() : undefined)
    await require('./ssh-session.cjs')(app)
  })

test(
  'Legacy SSH aliases reconnect through the Unix PATH',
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

test(
  'One SSH tab logs in before the others of its workspace reconnect',
  { skip: process.platform === 'win32' },
  async (t) => {
    const app = await desktop(t)
    // An isolated stand-in asks for a password, then runs the remote command locally.
    await fs.writeFile(
      path.join(app.folder, 'ssh'),
      '#!/bin/sh\nfor command; do :; done\necho START >> attempts\nread password\n' +
        '[ "$password" = right ] || exit 255\nSHELL=/bin/sh\neval "$command"\n',
      { mode: 0o700 },
    )
    const file = path.join(app.folder, 'attempts')
    const attempts = async () =>
      (await fs.readFile(file, 'utf8').catch(() => '')).split('START').length - 1
    await app.launch()
    app.send({ op: 'launch', ssh: { host: 'fm-fake', cwd: app.folder } })
    await app.until(() => app.state.spaces.length === 2)
    const pane = app.state.spaces[1].focus
    for (const n of [2, 3]) {
      app.send({ op: 'new', pane })
      await app.until(() => app.state.spaces[1].root.content.surfaces.length === n)
    }
    const ids = app.state.spaces[1].root.content.surfaces.map((tab) => tab.id)
    const live = () => ids.filter((id) => app.state.pids[id])
    const settled = async (expected) => {
      await app.until(() => live().length === expected)
      await delay(300)
      assert.equal(live().length, expected)
    }
    const connect = async () => {
      const before = await attempts()
      for (const id of ids) app.send({ op: 'reconnectSsh', id })
      await settled(1)
      while ((await attempts()) === before) await delay(20)
      assert.equal(await attempts(), before + 1)
    }
    app.send({ op: 'disconnectSsh', workspace: app.state.spaces[1].id })
    await settled(0)
    // A refused login starts no other prompt and leaves every tab ready to retry.
    await connect()
    app.send({ op: 'input', id: live()[0], data: 'wrong\r' })
    await settled(0)
    // Closing the tab that asks passes the login on.
    await connect()
    const [asking] = live()
    app.send({ op: 'close', id: asking })
    await app.until(() => live().length === 1 && live()[0] !== asking)
    // Asking for a waiting tab again starts it at once.
    const waiting = ids.find((id) => id !== asking && !app.state.pids[id])
    app.send({ op: 'reconnectSsh', id: waiting })
    await settled(2)
    app.send({ op: 'disconnectSsh', workspace: app.state.spaces[1].id })
    await settled(0)
    ids.splice(ids.indexOf(asking), 1)
    await connect()
    app.send({ op: 'input', id: live()[0], data: 'right\r' })
    await app.until(() => app.state.ssh_ready?.length === 1)
    await settled(2)
  },
)

test('A newly opened chat is on disk when its first draft becomes recoverable', async (t) => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-cold-chat-'))
  t.after(() => fs.rm(dir, { recursive: true, force: true }))
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const p = profile(dir, true, {})
  const chat = { id: 'new', kind: { type: 'chat' } }
  const spaces = [{ root: { content: { surfaces: [chat] } } }]
  p.update({ spaces })
  const draft = { draft: '미전송 초안', pending: ['queued'] }
  p.saveDraft(chat.id, draft)
  t.mock.timers.tick(200)
  const reopened = profile(dir, true, {})
  const restored = JSON.parse(await fs.readFile(reopened.layoutFile)).spaces[0].root.content
  const tabs = new Map(restored.surfaces.map((tab) => [tab.id, tab]))
  assert.deepEqual(reopened.recover(tabs), [{ chat: chat.id, recovery: draft }])
})

test('Retry a failed draft save at quit and discard partial writes', async (t) => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-draft-'))
  t.after(() => fs.rm(dir, { recursive: true, force: true }))
  const p = profile(dir, true, {})
  const recovery = path.join(dir, 'chat-recovery.json')
  const draft = { draft: '미전송', pending: ['uncertain'] }
  p.saveDraft('a', draft)
  await fs.mkdir(recovery)
  const win = { isDestroyed: () => true }
  assert.throws(() => p.finish(win))
  await fs.rmdir(recovery)
  p.finish(win)
  assert.deepEqual(JSON.parse(await fs.readFile(recovery)), { a: draft })
  const disk = require('node:fs')
  const write = disk.writeFileSync
  const fail = t.mock.method(disk, 'writeFileSync', (file, data, opts) => {
    write(file, data.slice(0, 4), opts)
    throw Error('disk full')
  })
  assert.throws(() => require('../profile.cjs').save(recovery, { a: 'changed' }), /disk full/)
  fail.mock.restore()
  assert.deepEqual(await fs.readdir(dir), ['chat-recovery.json'])
  assert.deepEqual(JSON.parse(await fs.readFile(recovery)), { a: draft })
})

test('Invalid chat history survives the next saved turn', async (t) => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-invalid-'))
  t.after(() => fs.rm(dir, { recursive: true, force: true }))
  const history = path.join(dir, 'chat-history.json')
  await fs.writeFile(history, '{"interrupted":')
  const p = profile(dir, true, {})
  p.remember({ sessionId: 'next', provider: 'codex' }, { prompt: 'hello', answer: 'world' })
  const backup = (await fs.readdir(dir)).find((f) => f.startsWith('chat-history.json.invalid-'))
  assert.ok(backup)
  assert.equal(await fs.readFile(path.join(dir, backup), 'utf8'), '{"interrupted":')
  assert.equal(p.transcript('next')[1].body, 'world')
})

test('Unreadable settings are kept and reported, and new ones still save', async (t) => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-invalid-'))
  t.after(() => fs.rm(dir, { recursive: true, force: true }))
  const options = path.join(dir, 'options.json')
  await fs.writeFile(options, '{ "font_size": 14, broken')
  const { invalidOptions } = profile(dir, true, {})
  assert.equal(await fs.readFile(invalidOptions, 'utf8'), '{ "font_size": 14, broken')
  await fs.writeFile(options, '{"font_size":14}')
  const next = profile(dir, true, {})
  assert.equal(next.invalidOptions, undefined)
  assert.equal(next.options.font_size, 14)
})
