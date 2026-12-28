// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const os = require('node:os')
const crypto = require('node:crypto')
const { installer, filename } = require('../installer.cjs')
const sign = require('../tools/sign-update.cjs')
const { updates } = require('../updates.cjs')

test('verify a pinned Desktop package, reject replay or tampering and recheck the rollback copy', async (t) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'fm-updater-'))
  t.after(() => fs.rmSync(directory, { recursive: true, force: true }))
  const { privateKey, publicKey } = crypto.generateKeyPairSync('ed25519')
  const contents = Buffer.from('package candidate')
  const name = filename('1.1.0')
  const file = path.join(directory, name)
  const old = path.join(directory, filename('0.9.0'))
  for (const pkg of [file, old]) {
    fs.writeFileSync(pkg, contents)
    await sign(pkg, privateKey.export({ format: 'pem', type: 'pkcs8' }))
  }
  const opened = []
  let allowed = false,
    payload = contents,
    source = old,
    state,
    requests = 0
  let hasPackage = true
  let offline = false
  const fetch = async (url, options) => {
    assert.equal(options.credentials, 'omit')
    if (url === 'https://github.com/flowmux-ai/flowmux/releases/latest') {
      assert.equal(options.method, 'HEAD')
      assert.equal(options.redirect, 'manual')
      return offline
        ? new Response(null, { status: 503 })
        : {
            ok: false,
            status: 302,
            headers: new Headers({
              location: 'https://github.com/flowmux-ai/flowmux/releases/tag/v1.1.0',
            }),
          }
    }
    const base = 'https://github.com/flowmux-ai/flowmux/releases/download/v1.1.0/' + name
    assert.ok([base, base + '.sig'].includes(url))
    if (options.method === 'HEAD') {
      if (url === base && !hasPackage) return new Response(null, { status: 404 })
      const length = url === base ? contents.length : 64
      return new Response(null, { status: 200, headers: { 'content-length': String(length) } })
    }
    requests++
    return new Response(url === base ? payload : fs.readFileSync(file + '.sig'))
  }
  const running = '1.0.0'
  const install = installer({
    publicKey: publicKey.export({ format: 'pem', type: 'spki' }),
    running,
    fetch,
    directory: path.join(directory, 'Downloads'),
    confirm: () => allowed,
    choose: () => source,
    open: (p) => {
      opened.push(p)
    },
  })
  const manager = updates({
    running,
    fetch,
    settings: { ignoredRelease: () => null },
    notify: (value) => (state = value),
    installer: install,
  })
  await manager.check()
  assert.equal(state.canInstall, true)
  offline = true
  await assert.rejects(manager.check(), /503/)
  assert.equal(state.canInstall, false)
  assert.equal(state.canRollback, true)
  assert.throws(() => manager.act('install', '1.1.0'), /again/)
  offline = false
  await manager.check()
  assert.equal(state.canInstall, true)
  assert.throws(() => manager.act('install', '1.0.1'), /changed/)
  await manager.act('install', '1.1.0')
  assert.equal(requests, 0)
  allowed = true
  for (const bad of [
    Buffer.from('x'),
    Buffer.alloc(contents.length + 1),
    Buffer.alloc(contents.length),
  ]) {
    payload = bad
    await assert.rejects(manager.act('install', '1.1.0'), /Incomplete|exceeds|signature/)
    assert.equal(opened.length, 0)
    assert.deepEqual(fs.readdirSync(path.join(directory, 'Downloads')), [])
  }
  payload = contents
  await manager.act('install', '1.1.0')
  assert.deepEqual(fs.readFileSync(opened[0]), contents)
  await manager.act('rollback')
  assert.equal(path.basename(opened[1]), path.basename(old))
  fs.copyFileSync(file + '.sig', old + '.sig')
  await assert.rejects(manager.act('rollback'), /signature/)
  source = file
  await assert.rejects(manager.act('rollback'), /older/)
  assert.equal(opened.length, 2)
  hasPackage = false
  await manager.check()
  assert.equal(state.canInstall, false)
  await assert.rejects(manager.act('install', '1.1.0'), /No signed/)
})

test('release names match the actual desktop packages', () => {
  assert.equal(filename('1.2.0', 'win32', 'x64'), 'flowmux-desktop_1.2.0_amd64.exe')
  assert.equal(filename('1.2.0', 'darwin', 'arm64'), 'flowmux-1.2.0-aarch64-apple-darwin.dmg')
  assert.equal(filename('1.2.0', 'linux', 'arm64'), 'flowmux-desktop_1.2.0_arm64.deb')
  assert.throws(() => filename('1.2.0', 'darwin', 'x64'))
  assert.throws(() => filename('1.2.0', 'win32', 'arm64'))
})
