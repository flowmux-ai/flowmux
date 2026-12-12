// SPDX-License-Identifier: GPL-3.0-or-later
// Only terminate the Electron child we started, after its isolated PTY confirms readiness.
const fs = require('node:fs'),
  path = require('node:path'),
  os = require('node:os')
const { spawn } = require('node:child_process')
const { setTimeout: delay } = require('node:timers/promises')
const assert = require('node:assert/strict')
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-reconnect-'))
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
async function main() {
  let app = run('start')
  let host, shell
  try {
    await wait(() => fs.existsSync(file('armed')) || app.child.exitCode !== null)
    host = JSON.parse(fs.readFileSync(file('desktop-host.json'))).pid
    shell = JSON.parse(fs.readFileSync(file('armed'))).pid
    assert.ok(app.child.kill('SIGKILL'))
    await app.exited
    assert.ok(!dead(host) && !dead(shell))
    fs.writeFileSync(file('go'), '')
    await wait(() => fs.existsSync(file('done')))
    if (process.platform === 'win32' || process.env.FLOWMUX_TEST_CLI) {
      const tree = JSON.parse(
        fs.readFileSync(file('offline.json'), 'utf8').replace(/^\uFEFF/, ''),
      ).tree
      assert.equal(
        tree.workspaces[0].panes[0].tabs[0].id,
        JSON.parse(fs.readFileSync(file('armed'))).id,
      )
      console.log('CLI returned the original terminal ID while Electron was absent')
    }
    app = run('recover')
    await wait(() => app.child.exitCode !== null || app.child.signalCode !== null)
    assert.equal(await app.exited, 0)
    await wait(() => dead(host) && dead(shell))
    assert.ok(!fs.existsSync(file('desktop-host.json')))
    console.log('Electron crash, reconnect and clean shutdown passed')
    if (!process.env.FLOWMUX_CAPTURE)
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 4 })
  } finally {
    if (app.child.exitCode === null && app.child.signalCode === null) {
      app.child.kill('SIGKILL')
      await app.exited
    }
    if (host && !dead(host) && fs.existsSync(file('desktop-host.json'))) {
      const profile = require('../daemon.cjs').profileHost(dir)
      if (profile.resume)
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
