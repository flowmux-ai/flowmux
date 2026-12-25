// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { connect, decode } = require('../transport.cjs')
const { setTimeout: delay } = require('node:timers/promises')
function isolatedEnv(extra = {}) {
  const env = { ...process.env, ...extra }
  delete env.FLOWMUX_DESKTOP_LAYOUT
  delete env.FLOWMUX_DESKTOP_SOCKET
  return env
}
test('frame decoder reassembles split and combined binary frames', () => {
  const events = [],
    read = decode((e) => events.push(e))
  const bytes = Buffer.from([0, 10, 27, 0xf0, 0x80])
  const data = Buffer.concat([Buffer.from('D' + '1'.repeat(36)), bytes])
  const frame = Buffer.alloc(4)
  frame.writeUInt32LE(data.length)
  const stream = Buffer.concat([frame, data, frame, data])
  for (let i = 0; i < stream.length; i += 3) read(stream.subarray(i, i + 3))
  assert.equal(events.length, 2)
  assert.deepEqual(Buffer.from(events[1].bytes), bytes)
  assert.equal(events[1].replay, false)
  data[0] = 'R'.charCodeAt(0)
  read(Buffer.concat([frame, data, stream]))
  assert.deepEqual(
    events.slice(2).map((e) => e.replay),
    [true, false, false],
  )
  assert.throws(() => read(Buffer.alloc(4)), /Invalid host frame/)
})
test(
  'PTY identity, real echo, resizing, workspace moves, exit and teardown',
  { timeout: 45000 },
  async (t) => {
    let state,
      fail,
      closed = false
    const log = new Map(),
      pids = []
    const host = connect(
      process.cwd(),
      (event) => {
        if (event.bytes) {
          log.set(event.id, (log.get(event.id) || '') + Buffer.from(event.bytes).toString())
          host.send({ op: 'ack', id: event.id })
        } else if (event.error) fail = event.error
        else if (event.spaces) state = event
      },
      (code) => {
        closed = true
        if (code) fail = 'exit ' + code
      },
      isolatedEnv({ TERM: 'dumb', NO_COLOR: '1', COLORTERM: '' }),
    )
    t.after(() => host.close())
    async function until(check) {
      for (let i = 0; i < 500; i++) {
        if (fail) throw Error(fail)
        if (check()) return
        await delay(20)
      }
      throw Error('Timeout waiting for ' + check)
    }
    await until(() => state)
    const first = state.spaces[0],
      pane = first.focus,
      id = first.root.content.active
    pids.push(state.pids[id])
    if (process.platform === 'win32') {
      await until(() => log.get(id)?.includes(']9;9;'))
      host.send({
        op: 'input',
        id,
        data: "Write-Output ('FlowShell-'+(Get-Process -Id $PID).ProcessName+'!')\r",
      })
      const shell = require('../shell.cjs').windowsShell(process.env, process.cwd())
      const name = require('node:path').parse(shell).name.toLowerCase()
      await until(() => log.get(id)?.toLowerCase().includes('flowshell-' + name + '!'))
      host.send({
        op: 'input',
        id,
        data: "Write-Output ('TERM-'+$env:TERM+'|'+$env:COLORTERM+'|'+$env:NO_COLOR+'!'); Write-Host -ForegroundColor Green ('Flow'+'Green')\r",
      })
      await until(() => log.get(id)?.includes('FlowGreen'))
      assert.match(log.get(id), /TERM-xterm-256color\|truecolor\|!/)
      // ConPTY can emit a leading 0; reset or set the next line's color before CRLF.
      assert.match(log.get(id), /\x1b\[(?:0;)?(?:38;5;10|92)m(?:\r\n)?FlowGreen/)
    }
    host.send({ op: 'resize', id, cols: 97, rows: 25 })
    const echo =
      process.platform === 'win32'
        ? "Write-Output ('flow'+'muxOK')\r"
        : "printf 'flow%s\\n' muxOK\r"
    host.send({ op: 'input', id, data: echo })
    await until(() => log.get(id)?.includes('flowmuxOK'))
    host.send({ op: 'new', pane })
    await until(() => state.spaces[0].root.content.surfaces.length === 2)
    const second = state.spaces[0].root.content.active
    pids.push(state.pids[second])
    host.send({ op: 'rename', id: second, title: '한글 이름' })
    host.send({ op: 'split', pane, direction: 'vertical' })
    await until(() => state.spaces[0].root.kind === 'split')
    const root = state.spaces[0].root
    assert.equal(root.first.content.surfaces[1].title, '한글 이름')
    const sibling = root.second.content.active
    pids.push(state.pids[sibling])
    host.send({ op: 'move', id: sibling, pane, index: 0 })
    await until(() => state.spaces[0].root.kind === 'leaf')
    assert.equal(state.spaces[0].root.content.surfaces[0].id, sibling)
    host.send({ op: 'background', id: second })
    await until(() => state.spaces.some((s) => s.background === pane))
    assert.equal(state.pids[second], pids[1])
    log.set(second, '')
    host.send({ op: 'input', id: second, data: echo })
    await until(() => log.get(second)?.includes('flowmuxOK'))
    host.send({ op: 'activate', id: second })
    await until(() => state.spaces.length === 1 && state.spaces[0].root.content.active === second)
    assert.equal(state.pids[second], pids[1])
    const pidsBeforeSplit = { ...state.pids }
    host.send({ op: 'splitTab', id: second, pane, direction: 'horizontal' })
    await until(() => state.spaces[0].root.kind === 'split')
    assert.deepEqual(state.pids, pidsBeforeSplit)
    assert.equal(state.spaces[0].root.second.content.active, second)
    host.send({ op: 'move', id: second, pane, index: 1 })
    await until(() => state.spaces[0].root.kind === 'leaf')
    assert.deepEqual(state.pids, pidsBeforeSplit)
    const workspace = require('node:crypto').randomUUID()
    host.send({ op: 'extract', id, workspace })
    await until(() => state.current === workspace)
    assert.deepEqual(state.pids, pidsBeforeSplit)
    assert.equal(state.spaces[1].root.content.active, id)
    log.set(id, '')
    host.send({ op: 'input', id, data: echo })
    await until(() => log.get(id)?.includes('flowmuxOK'))
    host.send({ op: 'move', id, pane, index: 0 })
    await until(() => state.spaces.length === 1)
    assert.deepEqual(state.pids, pidsBeforeSplit)
    const windows = process.platform === 'win32'
    host.send({
      op: 'shell',
      path: windows
        ? require('node:path').join(process.env.SystemRoot, 'System32', 'cmd.exe')
        : '/bin/sh',
    })
    host.send({ op: 'workspace' })
    await until(() => state.spaces.length === 2)
    const target = state.spaces[1]
    const custom = target.root.content.active
    pids.push(state.pids[custom])
    host.send({
      op: 'input',
      id: custom,
      data: windows ? 'echo Shell-%ComSpec%\r' : 'echo Shell-$0\r',
    })
    await until(() =>
      windows
        ? /Shell-.*cmd\.exe/i.test(log.get(custom))
        : log.get(custom)?.includes('Shell-/bin/sh'),
    )
    host.send({ op: 'shell', path: null })
    log.set(id, '')
    host.send({ op: 'input', id, data: echo })
    await until(() => log.get(id)?.includes('flowmuxOK'))
    host.send({ op: 'move', id, pane: target.focus, index: 1 })
    await until(() => state.spaces[1].root.content.active === id)
    assert.equal(state.pids[id], pids[0])
    host.send({ op: 'input', id, data: 'exit\r' })
    await until(() => !state.pids[id])
    host.send({ op: 'closeWorkspace', workspace: target.id })
    await until(() => state.spaces.length === 1)
    assert.equal(state.current, first.id)
    host.close()
    await until(() => closed)
    await until(() =>
      pids.every((pid) => {
        try {
          process.kill(pid, 0)
          return false
        } catch {
          return true
        }
      }),
    )
  },
)

test('a crashed tab, split or final shell cannot take down the host', { timeout: 45000 }, async (t) => {
  let layout, failure
  const host = connect(process.cwd(), (event) => {
    if (event.spaces) layout = event
    if (event.bytes) host.send({ op: 'ack', id: event.id })
    if (event.error) failure = Error(event.error)
  }, () => { failure = Error('host terminated') }, isolatedEnv())
  t.after(() => host.close())
  const until = async (condition) => {
    for (let n = 0; n < 500; n++) {
      if (failure) throw failure
      if (condition()) return
      await delay(20)
    }
    throw Error('Timed out ' + condition)
  }
  await until(() => layout?.spaces.length === 1)
  const { focus: pane, root } = layout.spaces[0]
  const first = root.content.active
  const original = layout.pids[first]
  for (const op of ['new', 'split']) {
    host.send({ op, pane, direction: 'vertical' })
    await until(() => Object.keys(layout.pids).length === 2)
    const victim = Object.keys(layout.pids).find((id) => id !== first)
    process.kill(layout.pids[victim], 'SIGKILL')
    await until(() => !layout.pids[victim])
    assert.equal(layout.pids[first], original)
    assert.equal(layout.spaces[0].root.content.active, first)
    assert.equal(layout.spaces[0].root.content.surfaces.length, 1)
  }
  process.kill(original, 'SIGKILL')
  await until(() => !layout.pids[first])
  assert.equal(layout.spaces.length, 1)
  assert.ok(layout.pids[layout.spaces[0].root.content.active])
})
test('A directory the shell reported outlives the periodic process scan', {
  timeout: 20000, skip: process.platform === 'win32',
}, async (t) => {
  // A nested shell reports its own directory while the tab's process stays where it was.
  const fs = require('node:fs'), path = require('node:path')
  const nested = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-nested-'))
  t.after(() => fs.rmSync(nested, { recursive: true, force: true }))
  let state
  const host = connect(process.cwd(), (event) => {
    if (event.bytes) host.send({ op: 'ack', id: event.id })
    else if (event.spaces) state = event
  }, () => {}, isolatedEnv())
  t.after(() => host.close())
  const tab = () => state.spaces[0].root.content.surfaces[0]
  while (!state) await delay(20)
  // Let the shell's own first prompt report come first.
  await delay(1500)
  host.send({ op: 'directory', id: tab().id, cwd: nested })
  while (tab().kind.cwd !== nested) await delay(20)
  await delay(4000)
  assert.equal(tab().kind.cwd, nested)
})
test('An agent only an interactive shell can find starts with a UTF-8 locale', {
  timeout: 20000, skip: process.platform === 'win32',
}, async (t) => {
  // Finder and Linux launchers start apps with a short PATH and no locale.
  const fs = require('node:fs'), path = require('node:path')
  const home = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-finder-'))
  t.after(() => fs.rmSync(home, { recursive: true, force: true }))
  const install = (version, names) => {
    const bin = path.join(home, '.nvm/versions/node', version, 'bin')
    fs.mkdirSync(bin, { recursive: true })
    for (const name of names)
      fs.writeFileSync(path.join(bin, name),
        '#!/bin/sh\necho "' + version + '|$LANG|$LC_CTYPE|$PATH" > "$HOME/out.tmp"\nmv "$HOME/out.tmp" "$HOME/out"\nread done\n',
        { mode: 0o755 })
  }
  install('v9.1.0', ['node', 'claude'])
  install('v20.1.0', ['node', 'claude'])
  install('v22.1.0', ['node'])
  let state, failure
  const env = isolatedEnv({ HOME: home, PATH: '/usr/bin:/bin:/usr/sbin:/sbin', FLOWMUX_DESKTOP_SHELL: '/bin/sh' })
  for (const name of ['LANG', 'LC_ALL', 'LC_CTYPE']) delete env[name]
  const host = connect(home, (event) => {
    if (event.bytes) host.send({ op: 'ack', id: event.id })
    if (event.spaces) state = event
    if (event.error) failure = Error(event.error)
  }, () => {}, env)
  t.after(() => host.close())
  while (!state) await delay(20)
  host.send({ op: 'launch', pane: state.spaces[0].focus, cwd: home, program: 'claude' })
  const file = path.join(home, 'out')
  for (let i = 0; !failure && !fs.existsSync(file) && i < 200; i++) await delay(50)
  if (failure) throw failure
  const [version, lang, ctype, PATH] = fs.readFileSync(file, 'utf8').trim().split('|')
  assert.equal(version, 'v20.1.0')
  assert.match(PATH, /^(?:[^:]*flowmux[^:]*:)*\/usr\/bin:\/bin:\/usr\/sbin:\/sbin:/)
  if (process.platform !== 'darwin') return
  assert.deepEqual([lang, ctype], ['en_US.UTF-8', 'en_US.UTF-8'])
  assert.ok(PATH.includes(':' + path.join(home, '.local/bin') + ':'))
  assert.ok(PATH.includes(':/opt/homebrew/bin:'))
})
