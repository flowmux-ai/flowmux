// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')
const { profileHost } = require('../daemon.cjs')
const windows = process.platform === 'win32'
test('Preload starts the host once and delivers early and live output in order', () => {
  const ipcRenderer = new (require('node:events').EventEmitter)()
  const sent = []
  const post = value => ipcRenderer.emit('desktop:event', {}, value)
  ipcRenderer.send = channel => {
    sent.push(channel)
    post({ settings: { font_size: 12 } })
  }
  let api
  const contextBridge = { exposeInMainWorld: (_, value) => { api = value } }
  require('node:vm').runInNewContext(fs.readFileSync(require.resolve('../preload.cjs'), 'utf8'), {
    process, require: () => ({ ipcRenderer, contextBridge }),
  })
  assert.deepEqual(sent, ['desktop:start'])
  const events = [{ spaces: [] }, { bytes: Buffer.from('first') }, { bytes: Buffer.from('last') }]
  post(events[0])
  post(events[1])
  const received = []
  api.start(event => received.push(event))
  post(events[2])
  assert.deepEqual(received, [{ settings: { font_size: 12 } }, ...events])
  assert.equal(sent.length, 1)
})
test(
  'Detached host drains PTY output, reattaches once and exits on explicit shutdown',
  { timeout: 45000 },
  async (t) => {
    const dir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-life-'))
    const env = { ...process.env }
    delete env.FLOWMUX_DESKTOP_LAYOUT
    let host,
      layout,
      log = '',
      error,
      rejected,
      replays = 0
    function attach() {
      const profile = profileHost(dir)
      host = profile.connect(
        dir,
        (event) => {
          if (event.error === 'Desktop command exceeds 8 MiB') rejected = true
          else if (event.error) error = event.error
          if (event.spaces) layout = event
          if (event.bytes) {
            log += Buffer.from(event.bytes).toString()
            if (event.replay) replays++
            else host.send({ op: 'ack', id: event.id })
          }
        },
        (code) => {
          if (code) error = error || 'unexpected host exit'
        },
        env,
      )
      return profile
    }
    let detached = false
    // A wall clock correction must not consume the host's connection budget.
    const now = Date.now
    let offset = 0
    t.mock.method(Date, 'now', () => now() + (offset += 30000))
    const first = attach()
    const pid = host.pid
    t.after(async () => {
      if (!ended(pid) && detached) attach()
      await host.close()
      if (ended(pid)) {
        try {
          fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
        } catch (err) {
          if (!windows || !['EPERM', 'EBUSY'].includes(err.code)) throw err
        }
      }
    })
    async function until(fn) {
      for (let i = 0; i < 350; i++) {
        if (error) throw Error(error)
        if (fn()) return
        await delay(35)
      }
      throw Error('Timeout ' + fn + ' last bytes ' + JSON.stringify(log.slice(-150)))
    }
    await until(() => layout && log.length)
    const sid = layout.spaces[0].root.content.active
    const shell = layout.pids[sid]
    const input = (data) => host.send({ op: 'input', data: data + '\r', id: sid })
    input(
      windows
        ? "$global:proof='Session'+'Preserved';Write-Output $proof"
        : "proof=Session'Preserved'; echo $proof",
    )
    await until(() => log.includes('SessionPreserved'))
    const gate = path.join(dir, 'go')
    input(
      windows
        ? "while(!(Test-Path go)){Start-Sleep -Milliseconds 50};[Console]::Write(('x'*600000));Write-Output ($proof+'Detached');New-Item done -ItemType File | Out-Null"
        : "while [ ! -f go ]; do sleep .05; done; printf '%0600000d' 0; echo ${proof}Detached; touch done",
    )
    await delay(150)
    host.detach()
    detached = true
    fs.writeFileSync(gate, '')
    await until(() => ended(pid) || fs.existsSync(path.join(dir, 'done')))
    assert.equal(ended(pid), false, 'Host exited on disconnect')
    layout = null
    log = ''
    const second = attach()
    detached = false
    assert(second.resume)
    assert.equal(second.control, first.control)
    assert.equal(host.pid, pid)
    await until(() => layout && log.includes('SessionPreservedDetached'))
    assert.equal(replays, 1)
    assert.equal(layout.pids[sid], shell)
    assert.equal(log.match(/SessionPreservedDetached/g).length, 1)
    input(windows ? "Write-Output ($proof+'Live')" : 'echo ${proof}Live')
    await until(() => log.includes('SessionPreservedLive'))
    assert.equal(log.match(/SessionPreservedLive/g).length, 1)

    const pane = layout.spaces[0].focus
    const tabs = () => layout.spaces[0].root.content.surfaces
    host.send({ op: 'surface', pane, kind: 'editor', value: __filename })
    await until(() => tabs().length === 2)
    const id = tabs()[1].id
    const open_files = Array.from({ length: 400 }, (_, i) => ({
      path: path.join(dir, '한글'.repeat(32) + i + '.txt'),
    }))
    const session = { open_files, active_file: open_files[0].path }
    assert.ok(Buffer.byteLength(JSON.stringify(session)) > 65536)
    host.send({ op: 'editorSession', id, session })
    await until(() => tabs()[1].kind.session.open_files.length === open_files.length)
    // A rejected multi-byte frame must not swallow the following command or end the PTY.
    host.send({ op: 'rename', id, title: '한'.repeat(3 * 1024 * 1024) })
    host.send({ op: 'rename', id, title: 'Still connected' })
    await until(() => rejected && tabs()[1].title === 'Still connected')
    assert.equal(layout.pids[sid], shell)
    await host.close()
    assert.ok(!fs.existsSync(path.join(dir, 'desktop-host.json')))
    function ended(pid) {
      try {
        process.kill(pid, 0)
        return false
      } catch (e) {
        return e.code === 'ESRCH'
      }
    }
    await until(() => ended(pid) && ended(shell))
  },
)

test(
  'The CLI cannot displace the first authenticated desktop attachment',
  { skip: windows },
  async (t) => {
    const tmp = require('node:os').tmpdir()
    const { randomUUID, randomBytes } = require('node:crypto')
    const dir = fs.mkdtempSync(path.join(tmp, 'fm-early-'))
    const id = randomUUID()
    const key = randomBytes(32).toString('hex')
    const sockets = path.join(tmp, 'flowmux-' + id)
    fs.mkdirSync(sockets, { mode: 0o700 })
    const hostSocket = path.join(sockets, 'host')
    const origin = path.join(sockets, 'origin')
    const child = require('../transport.cjs').launch(
      dir,
      {
        ...process.env,
        FLOWMUX_DESKTOP_SECRET: key,
        FLOWMUX_DESKTOP_ENDPOINT: hostSocket,
        FLOWMUX_DESKTOP_SOCKET: path.join(sockets, 'cli'),
      },
      true,
    )
    let host
    t.after(async () => {
      await host?.close()
      if (child.exitCode === null) child.kill()
      fs.rmSync(dir, { recursive: true, force: true })
      fs.rmSync(sockets, { recursive: true, force: true })
    })
    fs.writeFileSync(
      path.join(dir, 'desktop-host.json'),
      JSON.stringify({ id, key, pid: child.pid }),
    )
    for (let i = 0; i < 200 && !fs.existsSync(hostSocket); i++) await delay(20)
    assert.ok(fs.existsSync(hostSocket))
    await delay(100)
    assert.ok(!fs.existsSync(origin), 'CLI advertised before the desktop attached')
    let layout
    host = profileHost(dir).connect(
      dir,
      (e) => {
        if (e.spaces) layout = e
      },
      () => {},
      process.env,
    )
    for (let i = 0; i < 300 && (!layout || !fs.existsSync(origin)); i++) await delay(20)
    assert.ok(layout && fs.existsSync(origin))
    assert.equal(host.pid, child.pid)
  },
)

test('a reused live PID cannot retain a stale profile after reboot', (t) => {
  const { randomUUID, randomBytes } = require('node:crypto')
  const dir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'fm-reboot-'))
  const marker = path.join(dir, 'desktop-host.json')
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  for (const identity of windows ? ['previous-boot'] : [undefined, 'previous-boot']) {
    const id = randomUUID()
    fs.writeFileSync(
      marker,
      JSON.stringify({ id, key: randomBytes(32).toString('hex'), pid: process.pid, identity }),
    )
    const restored = profileHost(dir)
    assert.equal(restored.resume, false)
    assert.equal(restored.lostHost, true)
    assert.ok(!restored.control.includes(id))
    if (!windows) fs.rmdirSync(path.dirname(restored.control))
  }
})

test('a damaged session marker starts a new host instead of blocking every launch', (t) => {
  const dir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'fm-marker-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  for (const text of ['', '{"id":"', '{}', 'null']) {
    fs.writeFileSync(path.join(dir, 'desktop-host.json'), text)
    const restored = profileHost(dir)
    assert.equal(restored.resume, false)
    assert.equal(restored.lostHost, true)
    if (!windows) fs.rmdirSync(path.dirname(restored.control))
  }
})

test('A host that dies is reported as a failure', { timeout: 30000, skip: windows }, async (t) => {
  const dir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-life-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true, maxRetries: 3 }))
  const env = { ...process.env }
  delete env.FLOWMUX_DESKTOP_LAYOUT
  const ready = Promise.withResolvers(), exit = Promise.withResolvers(), errors = []
  const host = profileHost(dir).connect(dir, (event) => {
    if (event.error) errors.push(event.error)
    if (event.spaces) ready.resolve()
  }, exit.resolve, env)
  await ready.promise
  process.kill(host.pid, 'SIGKILL')
  assert.ok(await exit.promise)
  assert.match(errors.join(), /stopped unexpectedly/)
})
