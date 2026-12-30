// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const crypto = require('node:crypto')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { execFileSync, spawn } = require('node:child_process')
const { userCopy, stage, apply, tidy } = require('../user-copy.cjs')
const { installer, filename } = require('../installer.cjs')
const { updates } = require('../updates.cjs')
const sign = require('../tools/sign-update.cjs')
const skip = process.platform !== 'linux' || !fs.existsSync('/usr/bin/dpkg-deb')

const copyVersion = (app) =>
  JSON.parse(fs.readFileSync(path.join(app, 'resources/app/package.json'))).version
function writeCopy(app, version, name = 'flowmux-desktop') {
  fs.mkdirSync(path.join(app, 'resources/app/bin/cli'), { recursive: true })
  fs.writeFileSync(path.join(app, 'resources/app/package.json'), JSON.stringify({ name, version }))
  for (const file of ['flowmux-desktop', 'resources/app/bin/cli/flowmux-daemon'])
    fs.copyFileSync('/bin/sleep', path.join(app, file))
  fs.writeFileSync(
    path.join(app, 'resources/app/bin/cli/flowmuxctl'),
    '#!/bin/sh\necho "$*" > "$(dirname "$0")/ran"\n',
    { mode: 0o755 },
  )
}
function writeDeb(file, version, name) {
  const tree = fs.mkdtempSync(path.join(path.dirname(file), 'tree-'))
  writeCopy(path.join(tree, 'opt/flowmux'), version, name)
  fs.mkdirSync(path.join(tree, 'DEBIAN'))
  fs.writeFileSync(
    path.join(tree, 'DEBIAN/control'),
    `Package: flowmux\nVersion: ${version}\nArchitecture: all\nMaintainer: Test <t@example.invalid>\nDescription: test\n`,
  )
  execFileSync('dpkg-deb', ['--root-owner-group', '-Znone', '--build', tree, file])
}
function fixture(t, name = 'app') {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'fm-user-copy-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  const root = path.join(dir, 'flowmux')
  const app = path.join(root, name)
  writeCopy(app, '1.0.0')
  const make = (version, pkg) => {
    const work = fs.mkdtempSync(path.join(root, 'flowmux-install-'))
    writeDeb(path.join(work, 'flowmux.deb'), version, pkg)
    return path.join(work, 'flowmux.deb')
  }
  return { dir, root, app, make, copy: userCopy(path.join(app, 'flowmux-desktop'), root) }
}

test('only known per-user copies replace themselves', { skip }, (t) => {
  const { root, app, copy } = fixture(t)
  assert.equal(copy.app, app)
  const digest = path.join(root, 'desktop-' + 'a'.repeat(64))
  writeCopy(digest, '1.0.0')
  assert.equal(userCopy(path.join(digest, 'flowmux-desktop'), root).app, digest)
  const other = path.join(root, 'Flowmux-linux-x64')
  writeCopy(other, '1.0.0')
  assert.equal(userCopy(path.join(other, 'flowmux-desktop'), root), undefined)
  assert.equal(userCopy('/opt/flowmux/flowmux-desktop', root), undefined)
  assert.equal(userCopy(path.join(app, 'flowmux-desktop'), path.join(root, 'missing')), undefined)
})

test('a staged version moves in on quit and keeps files of running processes', { skip }, async (t) => {
  const { root, app, copy, make } = fixture(t)
  const agent = spawn(path.join(app, 'resources/app/bin/cli/flowmux-daemon'), ['60'])
  t.after(() => agent.kill())
  await new Promise((resolve) => agent.once('spawn', resolve))
  assert.equal(apply(copy), false)
  await stage(copy, make('1.1.0'), '1.1.0')
  // A second download before quitting supersedes the first one.
  await stage(copy, make('1.2.0'), '1.2.0')
  assert.equal(copyVersion(app), '1.0.0')
  assert.equal(apply(copy), true)
  assert.equal(copyVersion(app), '1.2.0')
  assert.equal(apply(copy), false)
  const ran = path.join(app, 'resources/app/bin/cli/ran')
  for (let i = 0; i < 100 && !(fs.existsSync(ran) && fs.readFileSync(ran, 'utf8')); i++)
    await new Promise((resolve) => setTimeout(resolve, 20))
  assert.equal(fs.readFileSync(ran, 'utf8'), 'hooks refresh-shims\n')
  const previous = () => fs.readdirSync(root).filter((name) => name.startsWith('.app.previous.'))
  const next = userCopy(path.join(app, 'flowmux-desktop'), root)
  await tidy(next)
  assert.equal(previous().length, 1)
  const exited = new Promise((resolve) => agent.once('exit', resolve))
  agent.kill()
  await exited
  await tidy(next)
  assert.deepEqual(previous(), [])
})

test('the last app to quit moves the staged version in', { skip }, async (t) => {
  const { app, copy, make } = fixture(t)
  const other = spawn(path.join(app, 'flowmux-desktop'), ['60'])
  t.after(() => other.kill())
  await new Promise((resolve) => other.once('spawn', resolve))
  await stage(copy, make('1.1.0'), '1.1.0')
  assert.equal(apply(copy), false)
  assert.equal(copyVersion(app), '1.0.0')
  const exited = new Promise((resolve) => other.once('exit', resolve))
  other.kill()
  await exited
  assert.equal(apply(copy), true)
  assert.equal(copyVersion(app), '1.1.0')
})

test('a chat host that outlives the app does not delay the update', { skip }, async (t) => {
  const { dir, app, copy, make } = fixture(t)
  fs.copyFileSync(fs.realpathSync('/bin/sh'), path.join(app, 'flowmux-desktop'))
  const script = path.join(dir, 'chat-host.cjs')
  fs.writeFileSync(script, 'read line\n')
  const host = spawn(copy.executable, [script, 'chat-host.json', 'live'])
  t.after(() => host.kill())
  await new Promise((resolve) => host.once('spawn', resolve))
  await stage(copy, make('1.1.0'), '1.1.0')
  assert.equal(apply(copy), true)
  assert.equal(copyVersion(app), '1.1.0')
})

test('an update never overwrites a copy installed in the meantime', { skip }, async (t) => {
  const { root, app, copy, make } = fixture(t)
  await stage(copy, make('1.1.0'), '1.1.0')
  // install.sh moves the running copy aside and puts its own build in place.
  fs.mkdirSync(path.join(root, '.app.previous.test'))
  fs.renameSync(app, path.join(root, '.app.previous.test/app'))
  writeCopy(app, '2.0.0')
  assert.equal(apply(copy), false)
  assert.equal(copyVersion(app), '2.0.0')
  await assert.rejects(stage(copy, make('1.1.0'), '1.1.0'), /Another installer/)
  await tidy(userCopy(path.join(app, 'flowmux-desktop'), root))
  assert.deepEqual(
    fs.readdirSync(root).filter((name) => name.startsWith('.')),
    [],
  )
})

test('a package with other contents is not staged', { skip }, async (t) => {
  const { app, copy, make } = fixture(t)
  await assert.rejects(stage(copy, make('1.1.1'), '1.1.0'), /Unexpected/)
  await assert.rejects(stage(copy, make('1.1.0', 'other'), '1.1.0'), /Unexpected/)
  assert.equal(apply(copy), false)
  assert.equal(copyVersion(app), '1.0.0')
})

test('a verified download reports progress and waits for a restart', { skip }, async (t) => {
  const { dir, root, app, copy } = fixture(t)
  const { privateKey, publicKey } = crypto.generateKeyPairSync('ed25519')
  const name = filename('1.1.0')
  const file = path.join(dir, name)
  writeDeb(file, '1.1.0')
  await sign(file, privateKey.export({ format: 'pem', type: 'pkcs8' }))
  let tampered = true
  const fetch = async (url, { method }) => {
    if (url.endsWith('/latest'))
      return new Response(null, {
        status: 302,
        headers: { location: 'https://github.com/flowmux-ai/flowmux/releases/tag/v1.1.0' },
      })
    const bytes = fs.readFileSync(url.endsWith('.sig') ? file + '.sig' : file)
    if (method === 'HEAD')
      return new Response(null, { headers: { 'content-length': String(bytes.length) } })
    if (tampered && !url.endsWith('.sig')) bytes[bytes.length - 1] ^= 1
    return new Response(bytes)
  }
  const states = []
  const manager = updates({
    running: '1.0.0',
    settings: { ignoredRelease: () => null },
    notify: (state) => states.push(state),
    fetch,
    installer: installer({
      publicKey: publicKey.export({ format: 'pem', type: 'spki' }),
      running: '1.0.0',
      directory: root,
      confirm: () => true,
      open: () => assert.fail('A per-user copy must not open the system installer'),
      install: (deb, target) => stage(copy, deb, target),
      fetch,
    }),
  })
  await manager.check()
  assert.equal(states.at(-1).canInstall, true)
  assert.equal(states.at(-1).inApp, true)
  await assert.rejects(manager.act('install', '1.1.0'), /signature/)
  assert.equal(states.at(-1).installing, null)
  assert.equal(states.at(-1).installed, null)
  assert.equal(apply(copy), false)
  tampered = false
  await manager.act('install', '1.1.0')
  assert.ok(states.some((state) => state.installing === 100))
  assert.equal(states.at(-1).installing, null)
  assert.equal(states.at(-1).installed, '1.1.0')
  // The same release is not offered again before the restart.
  await manager.check()
  assert.equal(states.at(-1).show, false)
  assert.equal(states.at(-1).available, null)
  assert.deepEqual(fs.readdirSync(root).filter((entry) => !entry.startsWith('.')), ['app'])
  assert.equal(apply(copy), true)
  assert.equal(copyVersion(app), '1.1.0')
})
