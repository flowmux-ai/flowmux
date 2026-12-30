// SPDX-License-Identifier: GPL-3.0-or-later
// Launch the packaged app, verified with its own CLI and a private PTY.
const fs = require('node:fs')
const path = require('node:path')
const os = require('node:os')
const assert = require('node:assert/strict')
const { execFile, spawn } = require('node:child_process')
const { setTimeout: delay } = require('node:timers/promises')
const exec = require('node:util').promisify(execFile)
const win = process.platform === 'win32'
const mac = process.platform === 'darwin'
const ext = win ? '.exe' : ''
const { version } = require('../package.json')
const installed = process.platform === 'linux' && process.argv.includes('--installed')
const base = installed
  ? '/opt/flowmux'
  : path.resolve(
      process.env.FLOWMUX_PACKAGE_OUT ||
        path.resolve(process.env.CARGO_TARGET_DIR || '../../target', 'desktop', version),
      'Flowmux-' + process.platform + '-' + process.arch,
    )
const folder = mac ? path.join(base, 'Flowmux.app', 'Contents') : base
const app = path.join(folder, mac ? 'Resources' : 'resources', 'app')
const exe = installed
  ? '/usr/bin/flowmux-desktop'
  : path.join(folder, mac ? 'MacOS/FlowmuxDesktop' : win ? 'Flowmux.exe' : 'flowmux-desktop')
const cli = path.join(app, 'bin', 'cli', 'flowmux' + ext)
async function checkIcons() {
  const source = (size) => fs.readFileSync(path.join(__dirname, '../../../resources/icons/flowmux-' + size + '.png'))
  assert.deepEqual(fs.readFileSync(path.join(app, 'dist/flowmux.png')), source(256))
  if (win) {
    // Only in this package test. Explorer uses the EXE resource, not the
    // BrowserWindow's icon, and packaging may silently omit a missing ICO.
    const binary = fs.readFileSync(exe)
    for (const size of [16, 24, 32, 48, 64, 96, 128, 256])
      assert.ok(binary.includes(source(size)), 'Missing embedded Windows icon ' + size)
  } else if (mac) {
    const file = path.join(folder, 'Resources', 'Flowmux.icns')
    assert.equal(fs.readFileSync(file).toString('ascii', 0, 4), 'icns')
    const plist = fs.readFileSync(path.join(folder, 'Info.plist'), 'utf8')
    for (const name of ['Documents', 'Desktop', 'Downloads'])
      assert.ok(plist.includes('<key>NS' + name + 'FolderUsageDescription</key>'), name)
  } else if (installed) {
    const desktop = fs.readFileSync('/usr/share/applications/com.flowmux.App.desktop', 'utf8')
    assert.match(desktop, /^Icon=com\.flowmux\.App$/m)
    assert.match(desktop, /^StartupWMClass=com\.flowmux\.App$/m)
    for (const size of [16, 24, 32, 48, 64, 96, 128, 256, 512])
      assert.deepEqual(fs.readFileSync('/usr/share/icons/hicolor/' + size + 'x' + size + '/apps/com.flowmux.App.png'), source(size))
  }
  console.log('Verified packaged Flowmux icons on ' + process.platform)
}

async function smoke() {
  await checkIcons()
  assert.equal(require(path.join(app, 'package.json')).version, version)
  for (const file of [
    'bin/flowmux-desktop-host' + ext,
    'bin/flowmux-desktop-cookies' + ext,
    'bin/cli/flowmuxctl' + ext,
    'dist/desktop.js',
    'dist/vector-worker.js',
    'dist/thorvg.wasm',
    'dist/NanumGothic.ttf',
    'dist/NanumGothic-LICENSE.txt',
    'licenses/@thorvg/webcanvas/LICENSE',
    'dist/office-worker.js',
    'dist/editor/main.js',
    'dist/editor/editor.worker.js',
    'dist/editor/ts.worker.js',
    'dist/fonts/inter-LICENSE.txt',
    'dist/skills/flowmux-team/scripts/team.py',
    'licenses/@xterm/xterm/LICENSE',
    'docs/legal/THIRD_PARTY_LICENSES.md',
    ...(win
      ? ['bin/conpty/OpenConsole.exe', 'bin/conpty/conpty.dll', 'bin/conpty/LICENSE.txt']
      : []),
  ])
    assert.ok(fs.statSync(path.join(app, file)).size > 0, file)
  const chunks = fs.readdirSync(path.join(app, 'dist/editor/chunks'))
  for (const lang of ['rust', 'tsMode'])
    assert.ok(chunks.some(file => file.startsWith(lang + '-') && file.endsWith('.js')), lang)
  for (const file of ['test', 'node_modules', '.git', 'dist/office'])
    assert.ok(!fs.existsSync(path.join(app, file)))
  const cwd = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'fm-candidate-')))
  const initial = path.join(cwd, 'profile')
  const env = Object.fromEntries(
    Object.entries(process.env).filter(
      ([k]) =>
        !/^(FLOWMUX_|ELECTRON_|XDG_(CONFIG|STATE|CACHE|DATA)_HOME|NODE_OPTIONS|INIT_CWD|CARGO_TARGET_DIR)/i.test(
          k,
        ),
    ),
  )
  Object.assign(env, {
    HOME: cwd,
    USERPROFILE: cwd,
    FLOWMUX_DESKTOP_PROFILE: initial,
    FLOWMUX_DESKTOP_CWD: cwd,
    XDG_CONFIG_HOME: cwd,
    XDG_DATA_HOME: cwd,
    CODEX_HOME: path.join(cwd, 'codex'),
    CLAUDE_CONFIG_DIR: path.join(cwd, 'claude'),
    GEMINI_CLI_HOME: cwd,
    FLOWMUX_DESKTOP_SHELL: win
      ? path.join(process.env.SystemRoot, 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe')
      : '/bin/bash',
  })
  // A terminal-only launch must not start any installed chat runtimes.
  const probe = path.join(cwd, 'catalog-started')
  if (win) {
    const key = Object.keys(env).find((k) => k.toLowerCase() === 'path') || 'Path'
    env[key] = cwd + path.delimiter + env[key]
    for (const name of ['codex', 'claude', 'gemini', 'opencode', 'agy', 'cline'])
      fs.writeFileSync(path.join(cwd, name + '.cmd'), '@echo ' + name + '>>"%~dp0catalog-started"\r\n')
  }
  const document = path.join(cwd, 'test document.md')
  const output = path.join(cwd, 'preview.png')
  fs.writeFileSync(document, '# Flowmux')
  const viewer = win ? exe : path.join(path.dirname(cli), 'flowmux-md-viewer')
  await exec(viewer, [...(win ? ['--flowmux-md-viewer'] : []), '--render-png', output, document],
    { env, cwd, timeout: 30000, windowsHide: true })
  assert.equal(fs.readFileSync(output).subarray(0, 8).toString('hex'), '89504e470d0a1a0a')
  await checkHelp(cwd, env)
  if (!win) await checkUnixCli(cwd, { ...env, FLOWMUX_RUNTIME_DIR: cwd })
  const { randomUUID } = require('node:crypto')
  const snapshot = path.join(cwd, 'state.json')
  const destination = path.join(cwd, 'imported')
  const id = randomUUID()
  const tab = { id, title: 'Terminal', kind: { type: 'terminal', cwd } }
  const paneRoot = {
    kind: 'leaf',
    id: randomUUID(),
    content: { type: 'tabs', active: id, surfaces: [tab] },
  }
  const workspace = {
    id: randomUUID(),
    name: 'GTK',
    location: { type: 'local', root_dir: cwd },
    surfaces: [{ root_pane: paneRoot }],
  }
  const data = JSON.stringify({ schema_version: 5, workspaces: [workspace] })
  fs.writeFileSync(snapshot, data)
  const check = await exec(exe, ['--check-gtk-import', snapshot, destination], {
    cwd,
    env,
    timeout: 30000,
    windowsHide: true,
  })
  assert.match(check.stdout, /"workspaces":1/)
  assert.equal(fs.readFileSync(snapshot, 'utf8'), data)
  assert.ok(!fs.existsSync(destination) && !fs.existsSync(initial))
  console.log('Packaged GTK import verified without publishing a profile')
  const profile = await require(path.join(app, 'tools/desktop-import.cjs')).pickProfile(
    { getPath: () => initial },
    {
      showOpenDialog: async () => ({ filePaths: [snapshot] }),
      showMessageBox: async () => ({ response: 1 }),
    },
    { isDestroyed: () => false },
    true,
  )
  assert.equal(path.dirname(profile), path.join(initial, 'gtk-profiles'))
  assert.equal(fs.readFileSync(path.join(profile, 'gtk-backup/state.json'), 'utf8'), data)
  env.FLOWMUX_DESKTOP_PROFILE = profile
  const back = path.join(cwd, 'back')
  await exec(exe, ['--export-gtk', profile, back], { cwd, env, windowsHide: true, timeout: 30000 })
  const gtk = JSON.parse(fs.readFileSync(path.join(back, 'state.json')))
  assert.equal(gtk.workspaces[0].surfaces[0].root_pane.id, paneRoot.id)
  const child = spawn(exe, [], { cwd, env, stdio: 'inherit' })
  let launchError
  child.once('error', (error) => {
    launchError = error
  })
  async function wait(fn) {
    const deadline = Date.now() + 30000
    while (Date.now() < deadline) {
      if (launchError) throw launchError
      assert.equal(child.signalCode, null)
      assert.equal(child.exitCode, null)
      const ok = await fn()
      if (ok) return ok
      await delay(100)
    }
    throw Error('Timed out waiting for ' + fn)
  }
  const marker = path.join(profile, 'desktop-host.json')
  const run = async (...args) =>
    JSON.parse((await exec(cli, ['--json', ...args], { cwd, env, timeout: 5000 })).stdout)
  let pane
  try {
    await wait(() => fs.existsSync(marker))
    if (installed && process.env.DISPLAY && !process.env.WAYLAND_DISPLAY) {
      await wait(async () => {
        const { stdout } = await exec('xwininfo', ['-root', '-tree'])
        for (const line of stdout.split('\n')) {
          const xid = line.match(/^\s*(0x[0-9a-f]+).*"com\.flowmux\.App"\)/)?.[1]
          if (!xid) continue
          const result = await exec('xprop', ['-id', xid, '-len', '64', '-f', '_NET_WM_ICON', '32c', '_NET_WM_PID', '_NET_WM_ICON'])
          if (result.stdout.includes('= ' + child.pid + '\n') && result.stdout.includes('= 256, 256')) return true
        }
      })
      console.log('Running window matched the desktop entry and advertised its icon')
    }
    // Read only. profileHost() is the single-writer entry point and clears the UI socket.
    const { id, key } = JSON.parse(fs.readFileSync(marker))
    env.FLOWMUX_SOCKET_PATH = win
      ? '\\\\.\\pipe\\flowmux-origin-' + id
      : path.join(os.tmpdir(), 'flowmux-' + id, 'origin')
    if (win)
      env.FLOWMUX_CLI_TOKEN = require('node:crypto')
        .createHmac('sha256', key)
        .update('terminal-cli')
        .digest('hex')
    pane = await wait(
      async () => (await run('tree').catch(() => null))?.tree?.workspaces[0]?.panes[0]?.id,
    )
    assert.equal(pane, paneRoot.id)
    const endpoint = env.FLOWMUX_SOCKET_PATH
    const selected = await run('--socket', endpoint, 'tree')
    assert.equal(selected.tree.workspaces[0].panes[0].id, pane)
    if (win) {
      await assert.rejects(run('--socket', endpoint + '-other', 'tree'), /Cannot forward/)
      const isolated = { ...env }
      delete isolated.FLOWMUX_SOCKET_PATH
      const direct = await exec(cli, ['--socket', endpoint, '--json', 'tree'], { cwd, env: isolated, timeout: 5000 })
      assert.equal(JSON.parse(direct.stdout).tree.workspaces[0].panes[0].id, pane)
    }
    assert.equal(fs.readFileSync(snapshot, 'utf8'), data)
    assert.ok(!fs.existsSync(path.join(initial, 'desktop-host.json')))
    console.log('Packaged desktop opened the imported GTK pane in a separate profile')
    async function enter(line) {
      await run('send-keys', pane, line)
      await run('send-key', 'Enter', '--pane', pane)
    }
    await enter(win ? "Write-Output ('FM'+ 'READY')" : "echo FM'READY'")
    await wait(async () =>
      (await run('read-screen', pane)).screen_contents.text.includes('FMREADY'),
    )
    if (win) {
      const target = ['--agent', 'claude-code']
      const skill = path.join(env.CLAUDE_CONFIG_DIR, 'skills', 'flowmux-browser', 'SKILL.md')
      await run('agent', 'install', ...target)
      assert.ok(fs.existsSync(skill))
      await run('agent', 'doctor', ...target)
      await run('agent', 'uninstall', '--skills-only', ...target)
      assert.ok(!fs.existsSync(skill))
      await assert.rejects(run('hooks', 'setup', '--agent', 'claude', '--flowmux-bin', exe))
      await run(
        'hooks',
        'setup',
        '--agent',
        'claude',
        '--flowmux-bin',
        path.join(app, 'bin', 'cli', 'flowmuxctl.exe'),
      )
      assert.match(
        fs.readFileSync(path.join(env.CLAUDE_CONFIG_DIR, 'settings.json'), 'utf8'),
        /flowmuxctl.exe/,
      )
      await run('hooks', 'uninstall', '--agent', 'claude')
      const command = [
        'agent',
        'run',
        '--background',
        '--',
        env.FLOWMUX_DESKTOP_SHELL,
        '-NoProfile',
        '-NoExit',
      ]
      const { instance, pid } = await run(...command)
      const list = async () => (await run('agent', 'ls')).executions
      assert.ok((await list())[0].background)
      await run('agent', 'open', instance, '--pane', pane)
      const [opened] = await list()
      assert.equal(opened.pid, pid)
      assert.equal(opened.pane, pane)
      assert.ok(!opened.background)
      await assert.rejects(run('agent', 'terminate', id))
      await run('agent', 'interrupt', instance)
      await assert.rejects(run('agent', 'terminate', instance, '--force'))
      const next = await run(...command)
      const socket = ['--host-socket', env.FLOWMUX_SOCKET_PATH]
      await assert.rejects(run('agent', 'handoff', '--host-socket', 'another-pipe'))
      await run('agent', 'handoff', next.instance, '--pane', pane, ...socket)
      assert.equal((await run('agent', 'terminate', instance)).requested, 1)
      await run('agent', 'stop-host', ...socket)
      await delay(5200)
      if ((await list()).some((row) => row.instance === instance))
        await run('agent', 'terminate', instance, '--force')
      await run('agent', 'stop-host', ...socket, '--force')
      assert.deepEqual(await list(), [])
      console.log('Managed ConPTY lifecycle, ownership, skills and hooks passed')
    }
    const found = path.join(cwd, 'cli-path.txt')
    await enter(
      win
        ? '(Get-Command flowmux.exe).Source | Set-Content cli-path.txt -Encoding UTF8'
        : 'command -v flowmux >cli-path.txt',
    )
    await wait(() => fs.existsSync(found))
    await enter('exit')
    for (let i = 0; i < 100 && child.exitCode === null; i++) await delay(100)
    assert.equal(child.exitCode, 0)
    assert.ok(!fs.existsSync(marker))
    if (win && fs.existsSync(probe))
      assert.fail('Unexpected chat CLI during terminal startup: ' + fs.readFileSync(probe, 'utf8').trim())
    assert.ok(!fs.existsSync(path.join(profile, 'layout.json')), 'Closed shell would reopen')
    assert.equal(
      fs.realpathSync.native(fs.readFileSync(found, 'utf8').trim()),
      fs.realpathSync.native(cli),
    )
    console.log('Packaged Flowmux', version, 'passed CLI, terminal I/O and shutdown')
  } finally {
    if (child.exitCode === null && !child.signalCode) {
      child.kill('SIGKILL')
      // The host normally survives a UI crash. End only this fixture's private shell.
      if (pane) await run('send-keys', pane, 'exit\r').catch(() => {})
    }
    if (child.exitCode === 0) fs.rmSync(cwd, { recursive: true, force: true, maxRetries: 3 })
  }
}
async function checkHelp(cwd, env) {
  const run = async (...args) => (await exec(cli, args, { env, cwd, timeout: 10000 })).stdout
  const commands = fs
    .readFileSync(path.join(__dirname, '../cli-comparison.csv'), 'utf8')
    .trim()
    .split('\n')
    .slice(1)
    .map((row) => row.split(',')[0])
  assert.ok(commands.includes('agent run') && commands.includes('hooks setup'))
  for (const command of commands)
    await run(...(command === '(root)' ? [] : command.split(' ')), '--help')
  console.log('Packaged CLI recognized', commands.length, 'GTK help paths')
}
async function checkUnixCli(cwd, env) {
  const run = async (...args) => (await exec(cli, args, { env, cwd, timeout: 10000 })).stdout
  // Only the installed Linux test uses the real systemd user service.
  // Its transient unit is scoped to the disposable runtime directory.
  const daemon = path.join(path.dirname(cli), 'flowmux-daemon')
  fs.accessSync(daemon, fs.constants.X_OK)
  const host = installed ? null : spawn(daemon, ['--agent-host'], { cwd, env, stdio: 'inherit' })
  const exited = host && require('node:events').once(host, 'exit')
  const socket = () =>
    fs.readdirSync(cwd).find((name) => /^flowmux-agent-host\.v\d+\.sock$/.test(name))
  const stop = () => run('agent', 'stop-host', '--host-socket', path.join(cwd, socket()))
  try {
    if (host) {
      for (let i = 0; !socket() && i < 100 && host.exitCode === null; i++) await delay(50)
      assert.ok(socket(), 'private Agent Host did not start')
    } else assert.ok(!socket())
    const { agent } = JSON.parse(
      await run('--json', 'agent', 'run', '--background', '--', '/bin/cat'),
    )
    assert.equal(agent.state, 'running')
    assert.ok(socket(), 'Expected a private runtime socket')
    const agents = JSON.parse(await run('--json', 'agent', 'ls'))
    assert.deepEqual(
      agents.map((row) => row.instance),
      [agent.instance],
    )
    await run('agent', 'terminate', agent.instance)
    await stop()
    for (let i = 0; (host ? host.exitCode === null : socket()) && i < 100; i++) await delay(50)
    if (host) assert.equal(host.exitCode, 0)
    else assert.ok(!socket(), 'The transient Agent Host did not stop')
    console.log('Packaged Agent Host launched, listed and retired a private PTY')
  } finally {
    if (host?.exitCode === null) host.kill()
    if (!host && socket()) await stop().catch(() => {})
    await exited
  }
}

smoke().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
