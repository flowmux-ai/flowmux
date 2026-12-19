// SPDX-License-Identifier: GPL-3.0-or-later
// Only terminate the Electron child we started, after its isolated PTY confirms readiness.
const fs = require('node:fs'),
  path = require('node:path'),
  os = require('node:os')
const { spawn, execFile } = require('node:child_process')
const exec = require('node:util').promisify(execFile)
const { setTimeout: delay } = require('node:timers/promises')
const assert = require('node:assert/strict')
const soak = Number(process.env.FLOWMUX_TEST_RECONNECT_SOAK_SECONDS || 0)
assert.ok(Number.isInteger(soak) && soak >= 0 && soak <= 86400)
assert.ok(
  !soak ||
    (!process.env.FLOWMUX_TEST_CHAT_RECOVERY &&
      (process.platform === 'win32' || process.env.FLOWMUX_TEST_CLI)),
)
// Host-only soaks can outlive a system temp sweep. Always create a fresh
// subdirectory even when a persistent scratch root is provided.
const root = process.env.FLOWMUX_TEST_ROOT || os.tmpdir()
const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(root, 'flowmux-reconnect-')))
const file = (name) => path.join(dir, name)
function run(stage) {
  const env = {
    ...process.env,
    FLOWMUX_DESKTOP_PROFILE: dir,
    FLOWMUX_DESKTOP_CWD: dir,
    FLOWMUX_TEST_RECONNECT: stage,
    FLOWMUX_TEST_BACKGROUND: '',
  }
  delete env.ELECTRON_RUN_AS_NODE
  const child = spawn(require('electron'), ['.', '--integration-test'], {
    cwd: path.resolve(__dirname, '..'),
    windowsHide: true,
    env,
    stdio: 'inherit',
  })
  const exited = new Promise((resolve, reject) => {
    child.once('error', reject)
    child.once('exit', resolve)
  })
  return { child, exited }
}
function dead(pid) {
  try {
    process.kill(pid, 0)
    return false
  } catch (e) {
    return e.code === 'ESRCH'
  }
}
async function wait(fn) {
  for (let i = 0; i < 500; i++) {
    if (fn()) return
    await delay(50)
  }
  throw Error('Timeout ' + fn)
}
// Sample just the surviving host and shell. RSS includes shared pages, so
// keep each series separate from the whole-app private working set gate.
async function soakMemory(host, shell) {
  assert([host, shell].every((pid) => Number.isSafeInteger(pid) && pid > 0))
  let values
  if (process.platform === 'win32') {
    const exe = path.join(
      process.env.SystemRoot,
      'System32',
      'WindowsPowerShell',
      'v1.0',
      'powershell.exe',
    )
    const query = [host, shell]
      .map((pid) => '[Diagnostics.Process]::GetProcessById(' + pid + ').WorkingSet64 / 1KB')
      .join(';')
    const result = await exec(exe, ['-NoProfile', '-NonInteractive', '-Command', query], {
      windowsHide: true,
      timeout: 15000,
    })
    values = result.stdout.trim().split(/\s+/).map(Number)
  } else {
    values = await Promise.all(
      [host, shell].map(async (pid) =>
        Number((await exec('ps', ['-o', 'rss=', '-p', String(pid)])).stdout.trim()),
      ),
    )
  }
  assert.equal(values.length, 2)
  assert(values.every((n) => Number.isFinite(n) && n > 0))
  console.log('Resident KiB', { host: values[0], shell: values[1] })
}
async function offlineTerminal(workspace, host, shell, profile) {
  const pane = workspace.panes[0].id,
    original = workspace.panes[0].tabs[0].id
  const windows = process.platform === 'win32'
  const cli = process.env.FLOWMUX_TEST_CLI || path.resolve(__dirname, '../bin/cli/flowmux.exe')
  const { control, cliToken, resume } = profile
  assert.ok(resume)
  const endpoint = windows
    ? control.replace('pipe\\flowmux-', 'pipe\\flowmux-origin-')
    : path.join(path.dirname(control), 'origin')
  const env = { ...process.env, FLOWMUX_SOCKET_PATH: endpoint }
  if (windows) env.FLOWMUX_CLI_TOKEN = cliToken
  const invoke = (...args) =>
    exec(cli, args, { env, windowsHide: true, timeout: 10000 }).then((r) => r.stdout)
  const read = async () =>
    JSON.parse(await invoke('--json', 'read-screen', pane)).screen_contents.text
  if (windows || /flowmux-desktop-ctl$/.test(cli)) {
    env.FLOWMUX_SURFACE_ID = original
    const here = JSON.parse(await invoke('--json', 'identify'))
    assert.deepEqual(here, { workspace: workspace.id, pane, surface: original, socket: endpoint })
    assert.ok(
      (await invoke('session-name'))
        .trim()
        .endsWith('-' + workspace.id.slice(0, 4) + '-' + original.slice(0, 4)),
    )
    assert.ok(JSON.parse(await invoke('--json', 'capabilities')).browser_verbs.includes('wait'))
    await assert.rejects(invoke('identify', '--session', 'no-such-agent'))
  }
  if (windows) {
    await assert.rejects(
      exec(cli, ['read-screen', pane], {
        env: { ...env, FLOWMUX_CLI_TOKEN: 'other' },
        windowsHide: true,
        timeout: 5000,
      }),
      /Run inside a Flowmux terminal/,
    )
  }
  await assert.rejects(invoke('send-keys', require('node:crypto').randomUUID(), 'invalid'))
  await assert.rejects(invoke('close-pane', pane), /last pane/i)
  await assert.rejects(invoke('close-tab', original, '--pane', pane), /last pane/i)
  const before = await read()
  assert.match(before, /FlowContinuedAfter/)
  assert.ok(!before.includes('\x1b'))
  const input = windows
    ? "Write-Host ($proof+'FromCLI') -ForegroundColor Yellow;Add-Content received 1"
    : 'printf \'%sFromCLI\\n\' "$proof";echo 1 >> received'
  await invoke('send-keys', pane, input)
  await invoke('send-key', 'Enter', '--pane', pane)
  await wait(() => fs.existsSync(file('received')))
  let after
  for (let i = 0; i < 40; i++) {
    after = await read()
    if (after.includes('FlowContinuedFromCLI')) break
    await delay(50)
  }
  assert.match(after, /FlowContinuedFromCLI/)
  assert.equal(after.split('\n').length, before.split('\n').length)
  assert.equal(after.split('FlowContinuedFromCLI').length, 2)
  assert.equal(fs.readFileSync(file('received'), 'utf8').trim(), '1')
  let lastMarker = 'FlowContinuedFromCLI'
  if (soak) {
    await soakMemory(host, shell)
    const started = performance.now()
    const expected = []
    const receipts = () => fs.readFileSync(file('receipts'), 'utf8').trim().split(/\r?\n/)
    do {
      const target = Math.min(soak * 1000, (expected.length + 1) * 300000)
      await delay(Math.max(0, target - (performance.now() - started)))
      assert.ok(
        fs.existsSync(file('desktop-host.json')),
        'Isolated test profile was removed during the soak',
      )
      // Exercise leading zeros on every run. PowerShell converts unquoted numeric
      // arguments to integers before Add-Content writes the receipt.
      const nonce = expected.length ? require('node:crypto').randomUUID().slice(0, 8) : '01036157'
      const command = windows
        ? "Write-Host ($proof+'" + nonce + "'); Add-Content receipts '" + nonce + "'"
        : 'echo "$proof"' + nonce + '; echo ' + nonce + ' >> receipts'
      const sent = performance.now()
      await invoke('send-keys', pane, command)
      await invoke('send-key', 'Enter', '--pane', pane)
      expected.push(nonce)
      await wait(() => fs.existsSync(file('receipts')) && receipts().length >= expected.length)
      assert.deepEqual(receipts(), expected)
      let screen = ''
      for (let i = 0; i < 40; i++) {
        screen = await read()
        if (screen.includes('FlowContinued' + nonce)) break
        await delay(80)
      }
      lastMarker = 'FlowContinued' + nonce
      assert.ok(screen.includes(lastMarker))
      console.log(
        'Offline CLI receipt',
        expected.length,
        Math.round((performance.now() - started) / 1000),
        's',
        Math.round(performance.now() - sent),
        'ms including CLI launch, shell execution and read-screen',
      )
      await soakMemory(host, shell)
    } while (expected.length * 300 < soak)
    assert.deepEqual(receipts(), expected)
  }
  // A second shell should have its own grid, even after its history wraps.
  const created = JSON.parse(
    await invoke('--json', 'new-tab', '--workspace', workspace.id, '--cwd', dir),
  ).surface_created
  assert.equal(created.pane, pane)
  assert.notEqual(created.id, original)
  const focus = (id) => invoke('focus-tab', id, '--pane', pane)
  await focus(created.id)
  await delay(700)
  const burst = windows
    ? "[Console]::Write(('x'*1200000));Write-Host ('Other'+'Grid') -ForegroundColor Cyan;New-Item burst -ItemType File|Out-Null"
    : "printf '%01200000d' 0;echo Other'Grid';touch burst"
  await invoke('send-keys', pane, burst)
  await invoke('send-key', 'Enter', '--pane', pane)
  await wait(() => fs.existsSync(file('burst')))
  let last
  for (let i = 0; i < 50; i++) {
    last = await read()
    if (last.replace(/\s/g, '').includes('OtherGrid')) break
    await delay(80)
  }
  assert.ok(last.replace(/\s/g, '').includes('OtherGrid'), last.slice(-300))
  assert.ok(!last.includes('FlowContinued'))
  const samples = []
  for (let i = 0; i < 5; i++) {
    const start = performance.now()
    const screen = await read()
    samples.push(Math.round(performance.now() - start))
    assert.ok(screen.replace(/\s/g, '').includes('OtherGrid'))
  }
  const readers = await Promise.all([read(), read(), read(), read()])
  for (const text of readers) assert.ok(text.replace(/\s/g, '').includes('OtherGrid'))
  console.log(
    'Second tab after 1.2M characters, 4 concurrent readers passed, serial reads in ms',
    samples,
  )
  await focus(original)
  assert.ok((await read()).includes(lastMarker))
  await focus(created.id)
  await invoke('close-tab', created.id, '--pane', pane)
  await assert.rejects(invoke('close-tab', created.id, '--pane', pane))
  const split = JSON.parse(await invoke('--json', 'split', pane, '--right')).pane_split_done
    .new_pane
  await assert.rejects(invoke('close-tab', original, '--pane', split))
  await invoke('close-pane', split)
  assert.equal(JSON.parse(await invoke('--json', 'tree')).tree.workspaces[0].panes.length, 1)
  for (let i = 0; i < 50; i++) {
    if (JSON.parse(await invoke('--json', 'tree')).tree.workspaces[0].panes[0].tabs.length === 1)
      break
    await delay(100)
  }
  assert.ok((await read()).includes(lastMarker))
  console.log(
    'Offline input and Enter executed once. Visible grid contained the live shell variable without VT escapes.',
  )
}
async function main() {
  let server
  if (process.env.FLOWMUX_TEST_CHAT_RECOVERY) {
    server = require('node:http').createServer((req, res) => {
      res.setHeader('Content-Type', 'text/html')
      res.setHeader('Cache-Control', 'no-store')
      if (req.url === '/account?private=1')
        res.setHeader('Set-Cookie', 'sid=fixture; Path=/; Max-Age=600; HttpOnly; SameSite=Lax')
      res.end('<title>Recovery page</title>' + (req.headers.cookie === 'sid=fixture' ? 'member' : 'guest'))
    })
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
    process.env.FLOWMUX_TEST_RECONNECT_PAGE =
      'http://127.0.0.1:' + server.address().port + '/account'
  }
  let app = run('start')
  let host, shell, profile
  try {
    await wait(() => fs.existsSync(file('armed')) || app.child.exitCode !== null)
    host = JSON.parse(fs.readFileSync(file('desktop-host.json'))).pid
    shell = JSON.parse(fs.readFileSync(file('armed'))).pid
    if (process.env.FLOWMUX_TEST_CHAT_RECOVERY === 'renderer') {
      await wait(() => app.child.exitCode !== null || app.child.signalCode !== null)
      assert.equal(await app.exited, 0)
      console.log('Shell renderer crashed while chat approval was pending')
    } else {
      assert.ok(app.child.kill('SIGKILL'))
      await app.exited
    }
    assert.ok(!dead(host) && !dead(shell))
    if (process.env.FLOWMUX_TEST_HOST_LOSS) {
      process.kill(host, 'SIGKILL')
      await wait(() => dead(host) && dead(shell))
      // Simulate PID reuse after a reboot. The old birth identity must not match
      // this independent, live test runner, and recovery must never signal it.
      const marker = file('desktop-host.json')
      const record = JSON.parse(fs.readFileSync(marker))
      assert.ok(record.identity)
      fs.writeFileSync(marker, JSON.stringify({ ...record, pid: process.pid }))
    } else if (!process.env.FLOWMUX_TEST_CHAT_RECOVERY) {
      fs.writeFileSync(file('go'), '')
      await wait(() => fs.existsSync(file('done')))
      if (process.platform === 'win32' || process.env.FLOWMUX_TEST_CLI) {
        const tree = JSON.parse(
          fs.readFileSync(file('offline.json'), 'utf8').replace(/^\uFEFF/, ''),
        ).tree
        if (process.platform === 'win32') {
          const identity = JSON.parse(fs.readFileSync(file('identity.json'), 'utf8').replace(/^\uFEFF/, ''))
          assert.equal(identity.workspace, tree.workspaces[0].id)
          assert.equal(identity.pane, tree.workspaces[0].panes[0].id)
          assert.equal(identity.surface, tree.workspaces[0].panes[0].tabs[0].id)
          console.log('The host-matched bundled CLI identified its actual PowerShell pane')
        }
        assert.equal(
          tree.workspaces[0].panes[0].tabs[0].id,
          JSON.parse(fs.readFileSync(file('armed'))).id,
        )
        console.log('CLI returned the original terminal ID while Electron was absent')
        profile = require('../daemon.cjs').profileHost(dir)
        await offlineTerminal(tree.workspaces[0], host, shell, profile)
      }
    }
    app = run('recover')
    await wait(() => app.child.exitCode !== null || app.child.signalCode !== null)
    assert.equal(await app.exited, 0)
    if (fs.existsSync(file('received')))
      assert.equal(fs.readFileSync(file('received'), 'utf8').trim(), '1')
    await wait(() => dead(host) && dead(shell))
    assert.ok(!fs.existsSync(file('desktop-host.json')))
    console.log('Electron crash, reconnect and clean shutdown passed')
    if (!process.env.FLOWMUX_CAPTURE)
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 4 })
  } finally {
    server?.closeAllConnections()
    server?.close()
    if (app.child.exitCode === null && app.child.signalCode === null) {
      app.child.kill('SIGKILL')
      await app.exited
    }
    if (host && !dead(host)) {
      // Reuse the authenticated handle for this exact test host even if the
      // directory was cleaned up while the renderer was disconnected.
      if (!profile && fs.existsSync(file('desktop-host.json')))
        profile = require('../daemon.cjs').profileHost(dir)
      if (profile?.resume)
        await profile
          .connect(
            dir,
            () => {},
            () => {},
            process.env,
          )
          .close()
    }
    if (fs.existsSync(dir)) console.log('Test profile', dir)
  }
}
main().catch((e) => {
  console.error(e)
  process.exitCode = 1
})
