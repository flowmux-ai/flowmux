// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { randomUUID } = require('node:crypto')
const { promisify } = require('node:util')
const { execFile } = require('node:child_process')
const { control, answer } = require('../control.cjs')
const cli =
  process.env.FLOWMUX_TEST_CLI ||
  (process.platform === 'win32'
    ? require('node:path').resolve(__dirname, '../bin/cli/flowmux.exe')
    : null)
const id = randomUUID(),
  pane = randomUUID(),
  tab = randomUUID()
const layout = {
  current: id,
  spaces: [
    {
      id,
      name: 'Flowmux',
      root: {
        kind: 'leaf',
        id: pane,
        content: {
          active: tab,
          surfaces: [{ id: tab, title: 'Shell', kind: { type: 'terminal', cwd: process.cwd() } }],
        },
      },
    },
  ],
}
test('IPC resolves only live targets', () => {
  const sent = []
  const send = (q) => sent.push(q)
  assert.ok(answer({ verb: 'surface_focus', surface: tab, pane: randomUUID() }, layout, send).error)
  assert.equal(answer({ verb: 'surface_focus', surface: tab, pane }, layout, send), 'ok')
  assert.deepEqual(sent, [{ op: 'selectTab', pane, id: tab }])
})
test('Screen reads and input resolve only the active live terminal, never a sibling', () => {
  const state = structuredClone(layout)
  state.pids = { [tab]: 42 }
  const q = { verb: 'pane_read_screen', pane }
  const invoke = (req) =>
    answer(req, state, null, null, null, null, (spec, encode) => {
      assert.equal(spec.id, tab)
      if (req.verb === 'pane_send_keys') assert.equal(spec.keys, 'test')
      return encode({ text: '한글\n' })
    })
  assert.deepEqual(invoke(q), { screen_contents: { text: '한글\n' } })
  assert.equal(invoke({ ...q, verb: 'pane_send_keys', keys: 'test' }), 'ok')
  assert.ok(invoke({ ...q, pane: randomUUID() }).error)
  assert.ok(invoke({ ...q, verb: 'pane_send_keys', keys: {} }).error)
  const content = state.spaces[0].root.content
  content.active = randomUUID()
  content.surfaces.push({ id: content.active, kind: { type: 'browser' } })
  assert.ok(invoke(q).error)
  content.active = tab
  delete state.pids[tab]
  assert.ok(invoke(q).error)
})
test('Existing Flowmux CLI reads preview IPC', { skip: !cli }, async (t) => {
  const ctl = control(
    () => layout,
    () => {},
    () => {},
  )
  t.after(() => ctl.close())
  for (const args of [['ping'], ['tree'], ['workspace', 'ls'], ['workspace', 'current']]) {
    const { stdout } = await promisify(execFile)(cli, args, {
      env: { ...process.env, FLOWMUX_SOCKET_PATH: ctl.endpoint },
      timeout: 8000,
    })
    assert.ok(stdout.trim())
  }
})
test(
  'Real CLI waits for the correct shell, preserves background focus and rejects bad roots',
  { skip: !cli, timeout: 30000 },
  async (t) => {
    let host,
      state,
      consoleText = ''
    const token = randomUUID()
    const ctl = control(
      () => state,
      (m) => host.send(m),
      () => {},
      undefined,
      undefined,
      token,
    )
    t.after(() => {
      host?.close()
      ctl.close()
    })
    const env = {
      ...process.env,
      FLOWMUX_SOCKET_PATH: ctl.endpoint,
      FLOWMUX_DESKTOP_SOCKET: ctl.endpoint,
      FLOWMUX_CLI_TOKEN: token,
    }
    delete env.FLOWMUX_DESKTOP_LAYOUT
    host = require('../transport.cjs').connect(
      process.cwd(),
      (event) => {
        if (event.created) ctl.complete(event)
        if (event.spaces) state = event
        if (event.bytes) {
          consoleText += Buffer.from(event.bytes).toString()
          host.send({ op: 'ack', id: event.id })
        }
      },
      () => {},
      env,
    )
    async function until(fn) {
      for (let i = 0; i < 250; i++) {
        if (fn()) return
        await new Promise((r) => setTimeout(r, 40))
      }
      throw Error('Timed out: ' + fn + ' last output ' + JSON.stringify(consoleText.slice(-500)))
    }
    await until(() => state)
    const current = state.current
    const call = async (args) =>
      JSON.parse(
        (
          await promisify(execFile)(cli, ['--json', ...args], {
            env,
            windowsHide: true,
            timeout: 12000,
          })
        ).stdout,
      )
    if (process.platform === 'win32') {
      const first = state.spaces[0].root.content.active
      await until(() => consoleText.includes(']9;9;'))
      host.send({
        op: 'input',
        id: first,
        data: "Write-Output ('cli'+(flowmux workspace current))\r",
      })
      await until(() => consoleText.includes('cli' + current))
    }
    const ws = (await call(['workspace', 'new', '--background', '--root', process.cwd()]))
      .workspace_created.id
    assert.equal(state.current, current)
    const second = state.spaces.find((s) => s.id === ws)
    const created = (await call(['new-tab', '--workspace', ws, '--cwd', process.cwd()]))
      .surface_created
    assert.equal(created.pane, second.focus)
    assert.ok(state.pids[created.id])
    const split = (await call(['split', 'pane:' + created.pane, '--right'])).pane_split_done
    // A split from the CLI keeps the workspace's focus.
    assert.equal(state.spaces.find((s) => s.id === ws).focus, created.pane)
    assert.equal(state.current, current)
    await call(['resize-pane', 'pane:' + created.pane, '--ratio', '0.61'])
    await until(() => Math.abs(state.spaces.find((s) => s.id === ws).root.ratio - 0.61) < 0.001)
    await assert.rejects(call(['resize-pane', 'pane:' + created.pane, '--ratio', '1.5']))
    await call(['select-pane', 'pane:' + split.new_pane])
    await until(() => state.spaces.find((s) => s.id === ws).focus === split.new_pane)
    assert.equal(state.current, current)
    await assert.rejects(
      call(['workspace', 'new', '--root', require('node:path').resolve(randomUUID())]),
    )
    assert.equal(state.spaces.length, 2)
    await assert.rejects(call(['close-tab', created.id, '--pane', split.new_pane]))
    await call(['close-tab', created.id, '--pane', created.pane])
    assert.ok(!state.pids[created.id])
    await call(['close-pane', split.new_pane])
    assert.equal(state.current, current)
    assert.equal(state.spaces.find((w) => w.id === ws).root.id, created.pane)
    await assert.rejects(call(['close-pane', created.pane]), /last pane/i)
    await assert.rejects(
      call(['close-tab', second.root.content.active, '--pane', created.pane]),
      /last pane/i,
    )
    assert.equal(state.spaces.length, 2)
  },
)
test('Closing a tool must confirm the exact target and never tear down the final workspace pane', () => {
  const state = structuredClone(layout)
  const invoke = (q) =>
    answer(q, state, null, null, null, null, null, null, (spec, check) => ({ spec, check }))
  assert.ok(invoke({ verb: 'pane_close', pane }).error)
  assert.ok(invoke({ verb: 'surface_close', pane, surface: tab }).error)
  const tool = randomUUID()
  state.spaces[0].root.content.surfaces.push({ id: tool, kind: { type: 'editor' } })
  assert.deepEqual(invoke({ verb: 'surface_close', pane, surface: tool }), {
    spec: { pane, surface: tool, expected: [tool] },
    check: true,
  })
  assert.equal(invoke({ verb: 'surface_close', pane, surface: tab }).check, false)
  assert.ok(invoke({ verb: 'surface_close', pane, surface: null }).error)
  assert.ok(invoke({ verb: 'pane_close', pane }).error)
})
test('SSH requests reply in GTK shapes from the SSH tabs of the workspace', async () => {
  const ws = randomUUID(),
    sshPane = randomUUID(),
    a = randomUUID(),
    b = randomUUID()
  const state = structuredClone(layout)
  state.spaces.push({
    id: ws,
    ssh: { host: 'devbox' },
    focus: sshPane,
    root: {
      kind: 'leaf',
      id: sshPane,
      content: {
        active: a,
        surfaces: [
          { id: a, kind: { type: 'terminal' } },
          { id: b, kind: { type: 'terminal' } },
          { id: randomUUID(), kind: { type: 'browser' } },
        ],
      },
    },
  })
  state.ssh = { [a]: { host: 'devbox' }, [b]: { host: 'devbox' } }
  const sent = [],
    created = []
  const forward = { id: randomUUID(), remote_port: 3000, local_port: 4000, https: false }
  const ssh = {
    states: new Map(),
    create: async (key, spec) => (created.push([key, spec]), { workspace: ws }),
    ports: async (q) => {
      assert.equal(q.workspace, ws)
      if (q.action === 'remove') throw Error('Forward not found')
      return [forward]
    },
  }
  const call = (request) =>
    answer({ verb: 'ssh', request }, state, (m) => sent.push(m), ...Array(8), ssh)
  const status = async (request) => (await call(request)).ssh.value
  assert.deepEqual(await status({ op: 'status', workspace: ws }), {
    workspace: ws,
    state: 'disconnected',
    generation: 0,
    error: null,
    tabs: { [a]: 'exited', [b]: 'exited' },
    forwards: [{ id: forward.id, remote_port: 3000, local_port: 4000, active: true }],
  })
  state.pids = { [a]: 1 }
  assert.equal((await status({ op: 'status', workspace: ws })).state, 'connecting')
  state.ssh_ready = [a]
  const live = await status({ op: 'status', workspace: ws })
  assert.equal(live.state, 'connected')
  assert.deepEqual(live.tabs, { [a]: 'running', [b]: 'exited' })
  for (const [request, message] of [
    [{ op: 'status', workspace: randomUUID() }, 'Workspace not found'],
    [{ op: 'status', workspace: id }, 'Target is not an SSH workspace'],
    [{ op: 'connect', workspace: ws }, 'Disconnect before reconnecting'],
    [{ op: 'forward_remove', workspace: ws, id: randomUUID() }, 'Forward not found'],
  ])
    assert.deepEqual(await call(request), { error: { code: 'internal', message } })
  const off = await status({ op: 'disconnect', workspace: ws })
  assert.equal(off.state, 'disconnected')
  assert.deepEqual(sent, [{ op: 'disconnectSsh', workspace: ws }])
  state.pids = {}
  sent.length = 0
  assert.equal((await status({ op: 'connect', workspace: ws })).state, 'connecting')
  assert.deepEqual(sent, [
    { op: 'reconnectSsh', id: a },
    { op: 'reconnectSsh', id: b },
  ])
  const request_id = randomUUID()
  assert.deepEqual(
    await status({
      op: 'create',
      request_id,
      name: 'Dev',
      config: { target: { host: '::1', user: 'me', port: 2222 }, cwd: '/srv', tmux: true },
      command: ['make', 'test'],
    }),
    { workspace: ws },
  )
  assert.deepEqual(created, [
    [
      request_id,
      {
        ssh: {
          host: 'me@[::1]',
          port: 2222,
          identity_file: null,
          config_file: null,
          cwd: '/srv',
          tmux: true,
        },
        name: 'Dev',
        command: ['make', 'test'],
      },
    ],
  ])
  assert.equal(
    (await call({ op: 'create', request_id, config: { target: { host: 'x' } }, command: ['\0'] }))
      .error.message,
    'Command contains a NUL byte',
  )
  // A mistyped field is refused here, never forwarded to the host.
  for (const config of [
    { target: { host: 'x', port: '22' } },
    { target: { host: 'x', port: 0 } },
    { target: { host: 'x', port: 65536 } },
    { target: { host: 'x', port: 22.5 } },
    { target: { host: 'x', identity_file: 1 } },
    { target: { host: 'x', config_file: {} } },
    { target: { host: 'x' }, cwd: ['/srv'] },
  ])
    assert.deepEqual(await call({ op: 'create', request_id, config }), {
      error: { code: 'invalid_argument', message: 'Invalid SSH workspace request' },
    })
  assert.equal(created.length, 1)
})
test('Simultaneous SSH connects open one tab until the host reports it', async () => {
  const ws = randomUUID(),
    sshPane = randomUUID()
  const state = structuredClone(layout)
  state.spaces.push({
    id: ws,
    ssh: { host: 'devbox' },
    focus: sshPane,
    root: { kind: 'leaf', id: sshPane, content: { active: null, surfaces: [] } },
  })
  const sent = []
  const ssh = { states: new Map(), ports: async () => [] }
  const call = (request) =>
    answer({ verb: 'ssh', request }, state, (m) => sent.push(m), ...Array(8), ssh)
  const [first, second] = await Promise.all([
    call({ op: 'connect', workspace: ws }),
    call({ op: 'connect', workspace: ws }),
  ])
  assert.equal(first.ssh.value.state, 'connecting')
  assert.deepEqual(second, {
    error: { code: 'internal', message: 'Disconnect before reconnecting' },
  })
  assert.deepEqual(sent, [{ op: 'new', pane: sshPane }])
  assert.equal((await call({ op: 'status', workspace: ws })).ssh.value.state, 'connecting')
  assert.equal((await call({ op: 'disconnect', workspace: ws })).ssh.value.state, 'disconnected')
  assert.equal((await call({ op: 'connect', workspace: ws })).ssh.value.state, 'connecting')
  assert.equal(sent.filter((m) => m.op === 'new').length, 2)
})
test(
  'SSH status replies a failure the host reported until the next login',
  { skip: process.platform === 'win32' },
  async (t) => {
    const ws = randomUUID(),
      sshPane = randomUUID(),
      sshTab = randomUUID()
    const state = structuredClone(layout)
    state.spaces.push({
      id: ws,
      ssh: { host: 'devbox' },
      focus: sshPane,
      root: {
        kind: 'leaf',
        id: sshPane,
        content: { active: sshTab, surfaces: [{ id: sshTab, kind: { type: 'terminal' } }] },
      },
    })
    state.ssh = { [sshTab]: { host: 'devbox' } }
    const sent = []
    const ctl = control(
      () => state,
      (m) => sent.push(m),
      () => {},
      undefined,
      undefined,
      undefined,
      async () => [],
    )
    t.after(() => ctl.close())
    const ssh = (op) =>
      new Promise((resolve, reject) => {
        const socket = require('node:net').connect(ctl.endpoint)
        let text = ''
        socket.on('data', (d) => (text += d)).on('error', reject)
        socket.on('end', () => resolve(JSON.parse(text)))
        socket.write(
          JSON.stringify({ id: 1, kind: 'request', verb: 'ssh', request: { op, workspace: ws } }) +
            '\n',
        )
      }).then((reply) => reply.ssh.value)
    const error = 'SSH exited (255); see authentication output'
    ctl.sshState(ws, { state: 'failed', error })
    assert.deepEqual(await ssh('status'), {
      workspace: ws,
      state: 'failed',
      generation: 0,
      error,
      tabs: { [sshTab]: 'exited' },
      forwards: [],
    })
    const connecting = await ssh('connect')
    assert.deepEqual(
      [connecting.state, connecting.generation, connecting.error],
      ['connecting', 1, null],
    )
    // A failed attempt may be retried at once.
    ctl.sshState(ws, { state: 'failed', error })
    assert.equal((await ssh('status')).state, 'failed')
    assert.equal((await ssh('connect')).generation, 2)
    assert.equal(sent.length, 2)
    ctl.sshState(ws, null)
    state.pids = { [sshTab]: 1 }
    const login = await ssh('status')
    assert.deepEqual([login.state, login.generation, login.error], ['connecting', 3, null])
  },
)
test(
  'Real CLI creates an SSH workspace, once per request ID, and follows its tab',
  { skip: !cli || process.platform === 'win32', timeout: 30000 },
  async (t) => {
    let host, state
    const ctl = control(
      () => state,
      (m) => host.send(m),
      () => {},
      undefined,
      undefined,
      undefined,
      async (q) => (q.action === 'list' ? [] : Promise.reject(Error('SSH is not connected'))),
    )
    const folder = require('node:fs').mkdtempSync(
      require('node:path').join(require('node:os').tmpdir(), 'fm-ssh-cli-'),
    )
    t.after(() => {
      host?.close()
      ctl.close()
      require('node:fs').rmSync(folder, { recursive: true, force: true })
    })
    // The client waits for a server that never answers, so no network is used.
    const config = require('node:path').join(folder, 'config')
    require('node:fs').writeFileSync(config, 'Host fixture\n  ProxyCommand sleep 60\n')
    const env = { ...process.env, FLOWMUX_SOCKET_PATH: ctl.endpoint }
    delete env.FLOWMUX_DESKTOP_LAYOUT
    host = require('../transport.cjs').connect(
      process.cwd(),
      (event) => {
        if (event.created) ctl.complete(event)
        if (event.spaces) state = event
        if (event.bytes) host.send({ op: 'ack', id: event.id })
      },
      () => {},
      env,
    )
    async function until(fn) {
      for (let i = 0; i < 250 && !fn(); i++) await new Promise((r) => setTimeout(r, 40))
      assert.ok(fn(), String(fn))
    }
    await until(() => state)
    const call = async (args) =>
      JSON.parse(
        (await promisify(execFile)(cli, ['--json', 'ssh', ...args], { env, timeout: 12000 }))
          .stdout,
      ).ssh.value
    const made = await call([
      'connect',
      'fixture',
      '--config-file',
      config,
      '--name',
      'Dev',
      '--',
      'echo',
      'hi',
    ])
    assert.equal(made.state, 'connecting')
    const ws = made.workspace
    await until(() => state.spaces.some((w) => w.id === ws))
    const space = state.spaces.find((w) => w.id === ws)
    assert.equal(space.name, 'Dev')
    assert.equal(space.ssh.config_file, config)
    const tab = space.root.content.active
    await until(() => state.pids[tab])
    const status = await call(['status', '--workspace', ws])
    assert.equal(status.state, 'connecting')
    assert.deepEqual(status.tabs, { [tab]: 'starting' })
    await assert.rejects(call(['reconnect', '--workspace', ws]), /Disconnect before reconnecting/)
    await assert.rejects(
      call(['status', '--workspace', state.spaces[0].id]),
      /not an SSH workspace/,
    )
    assert.equal((await call(['disconnect', '--workspace', ws])).state, 'disconnected')
    await until(() => !state.pids[tab])
    assert.equal((await call(['reconnect', '--workspace', ws])).state, 'connecting')
    await until(() => state.pids[tab])
    await call(['disconnect', '--workspace', ws])
    await until(() => !state.pids[tab])
    assert.equal(state.spaces.length, 2)
    // A retried request ID names the first workspace and never opens another.
    const raw = (request) =>
      new Promise((resolve, reject) => {
        const socket = require('node:net').connect(ctl.endpoint)
        let text = ''
        socket.on('data', (d) => (text += d)).on('error', reject)
        socket.on('end', () => resolve(JSON.parse(text)))
        socket.write(JSON.stringify({ id: 1, kind: 'request', verb: 'ssh', request }) + '\n')
      })
    const request = {
      op: 'create',
      request_id: randomUUID(),
      config: { target: { host: 'fixture', config_file: config } },
    }
    const first = (await raw(request)).ssh.value
    assert.equal(first.state, 'connecting')
    assert.deepEqual((await raw(request)).ssh.value, { workspace: first.workspace })
    assert.equal(state.spaces.length, 3)
    await call(['disconnect', '--workspace', first.workspace])
  },
)

test(
  'CLI completion and streamed OSC notices keep their source and stdout',
  { skip: !cli },
  async (t) => {
    const notices = []
    const ctl = control(
      () => layout,
      () => {},
      (m) => notices.push(m),
    )
    t.after(() => ctl.close())
    const options = {
      env: {
        ...process.env,
        FLOWMUX_SOCKET_PATH: ctl.endpoint,
        FLOWMUX_SURFACE_ID: tab,
        FLOWMUX_PANE_ID: pane,
      },
      timeout: 8000,
      windowsHide: true,
    }
    await promisify(execFile)(
      cli,
      ['notify-complete', '--agent', 'Claude', '--pane', pane],
      options,
    )
    const bytes = 'before\x1b]777;notify;Ready;한글\x07after\n'
    const stream = promisify(execFile)(cli, ['notify-stream', '--pane', pane], options)
    stream.child.stdin.end(bytes)
    assert.equal((await stream).stdout, bytes)
    assert.deepEqual(
      notices.map(({ notice, detail }) => [notice, detail.title, detail.body, detail.level]),
      [
        [tab, 'Claude ready', 'task complete', 'turn_completed'],
        [tab, 'Ready', '한글', 'info'],
      ],
    )
  },
)

test('CLI theme import stays in the selected config directory', { skip: !cli }, async (t) => {
  const fs = require('node:fs')
  const path = require('node:path')
  const root = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'fm-theme-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const file = path.join(root, 'example.theme')
  const theme = 'background = #223355\n'
  fs.writeFileSync(file, theme)
  const call = (...args) =>
    promisify(execFile)(cli, ['theme', ...args], {
      env: { ...process.env, XDG_CONFIG_HOME: root },
      timeout: 8000,
      windowsHide: true,
    })
  assert.match((await call('path')).stdout, /exists=false/)
  await call('import', file)
  assert.match((await call('path')).stdout, /exists=true/)
  assert.equal(fs.readFileSync(path.join(root, 'flowmux', 'theme'), 'utf8'), theme)
})
