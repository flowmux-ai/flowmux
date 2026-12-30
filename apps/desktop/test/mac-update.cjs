// SPDX-License-Identifier: GPL-3.0-or-later
// Update an installed Flowmux.app from a disk image the way the app does:
// node test/mac-update.cjs IMAGE FLOWMUX_APP VERSION
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { execFileSync, spawn } = require('node:child_process')
const { once } = require('node:events')
const { userCopy, stage, apply } = require('../user-copy.cjs')

async function run([image, bundle, version]) {
  const contents = path.join(bundle, 'Contents')
  const executable = path.join(contents, 'MacOS/FlowmuxDesktop')
  const copy = userCopy(executable)
  assert.ok(copy, 'This copy cannot update itself')
  const before = fs.lstatSync(contents).ino
  assert.notEqual(await stage(copy, image, version), false)
  assert.equal(fs.lstatSync(contents).ino, before, 'The open version changed before quitting')
  // A second window from this copy delays the swap. The chat host does not.
  const node = (...args) =>
    spawn(executable, args, { env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' }, stdio: 'ignore' })
  const idle = path.join(fs.mkdtempSync('/tmp/fm-mac-update-'), 'idle.cjs')
  fs.writeFileSync(idle, 'setTimeout(() => {}, 60000)')
  const chat = path.join(path.dirname(idle), 'chat-host.cjs')
  fs.copyFileSync(idle, chat)
  const other = node(idle)
  await once(other, 'spawn')
  assert.equal(apply(copy), false, 'Swapped below another running app')
  other.kill()
  await once(other, 'exit')
  const host = node(chat)
  await once(host, 'spawn')
  assert.equal(apply(copy), true, 'The new version did not move in')
  host.kill()
  assert.notEqual(fs.lstatSync(contents).ino, before)
  execFileSync('codesign', ['--verify', '--deep', '--strict', bundle], { stdio: 'inherit' })
  const cli = path.join(contents, 'MacOS/flowmux')
  assert.equal(execFileSync(cli, ['--version'], { encoding: 'utf8' }).trim(), 'flowmux ' + version)
  const left = fs.readdirSync(path.dirname(bundle)).filter((name) => /\.(next-|pending)/.test(name))
  assert.deepEqual(left, [])
  fs.rmSync(path.dirname(idle), { recursive: true })
  console.log('Updated ' + bundle + ' to ' + version)
}
run(process.argv.slice(2)).catch((e) => {
  console.error(e)
  process.exitCode = 1
})
