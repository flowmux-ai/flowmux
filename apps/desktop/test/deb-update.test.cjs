// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const crypto = require('node:crypto')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { spawnSync } = require('node:child_process')
const { available, install } = require('../deb-update.cjs')
const { filename } = require('../installer.cjs')
const sign = require('../tools/sign-update.cjs')
const skip = process.platform !== 'linux' || process.getuid() === 0

test('only the installed package updates itself through polkit', () => {
  assert.equal(available('/home/user/.local/share/flowmux/app/flowmux-desktop'), false)
  assert.equal(available('/opt/flowmux/other'), false)
})

test('a refused password stops the update and other failures fall back', { skip }, async () => {
  const run = (script) => install('package.deb', ['/bin/sh', '-c', script, 'sh'])
  assert.equal(await run('test "$1" = package.deb'), true)
  await assert.rejects(run('exit 126'), /administrator password/)
  assert.equal(await run('echo no agent >&2; exit 127'), false)
  assert.equal(await run('exit 1'), false)
  assert.equal(await install('package.deb', ['/missing/pkexec']), false)
})

// Without root apt always refuses, so reaching apt means the package was accepted.
test('the root helper accepts only a signed Flowmux package', { skip }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'fm-deb-update-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  const { privateKey, publicKey } = crypto.generateKeyPairSync('ed25519')
  const pem = privateKey.export({ format: 'pem', type: 'pkcs8' })
  const app = path.join(dir, 'app')
  fs.mkdirSync(app)
  for (const file of ['deb-update.cjs', 'installer.cjs', 'updates.cjs'])
    fs.copyFileSync(path.join(__dirname, '..', file), path.join(app, file))
  const updateKey = publicKey.export({ format: 'pem', type: 'spki' })
  fs.writeFileSync(path.join(app, 'package.json'), JSON.stringify({ updateKey }))
  const helper = (file) => {
    const { status, stderr } = spawnSync(process.execPath, [path.join(app, 'deb-update.cjs'), file], {
      encoding: 'utf8',
    })
    assert.equal(status, 1)
    return stderr
  }
  const file = path.join(dir, filename('1.1.0'))
  fs.writeFileSync(file, 'not a real package')
  await sign(file, pem)
  assert.match(helper(file), /apt-get failed/)

  const other = path.join(dir, 'other.deb')
  fs.copyFileSync(file, other)
  assert.match(helper(other), /Unsupported update target/)
  const link = path.join(dir, filename('1.2.0'))
  fs.symlinkSync(file, link)
  assert.match(helper(link), /ELOOP/)
  // A valid signature of one release does not cover another name or other contents.
  const renamed = path.join(dir, filename('1.3.0'))
  fs.copyFileSync(file, renamed)
  fs.copyFileSync(file + '.sig', renamed + '.sig')
  assert.match(helper(renamed), /signature verification failed/)
  fs.appendFileSync(file, 'x')
  assert.match(helper(file), /signature verification failed/)
  fs.rmSync(file + '.sig')
  assert.match(helper(file), /ENOENT/)
  assert.match(helper(''), /Unsupported update target/)
})
