// SPDX-License-Identifier: GPL-3.0-or-later
// Install a signed release over the Debian package in /opt/flowmux.
// `install` runs in Flowmux and asks for the password through polkit. The rest of
// this file then runs as root (packaging/desktop/install-update) and must not trust
// its caller: it checks a private copy of the package against the key in the
// root-owned installation, so it can only ever install a signed Flowmux release.
const fs = require('node:fs')
const path = require('node:path')
const crypto = require('node:crypto')
const { spawn, spawnSync } = require('node:child_process')
const { filename, payload, packageVersion, max } = require('./installer.cjs')
const helper = '/usr/lib/flowmux/install-update'
const pkexec = '/usr/bin/pkexec'

const available = (executable) =>
  executable === '/opt/flowmux/flowmux-desktop' && fs.existsSync(helper) && fs.existsSync(pkexec)

// Returns false when polkit cannot ask or apt fails. The caller then opens the
// package in the system installer.
function install(file, command = [pkexec, helper]) {
  return new Promise((resolve, reject) => {
    // Without a terminal of its own pkexec uses the desktop's password dialog.
    const child = spawn(command[0], [...command.slice(1), file], {
      detached: true,
      stdio: ['ignore', 'ignore', 'pipe'],
    })
    let log = ''
    child.stderr.setEncoding('utf8').on('data', (text) => (log = (log + text).slice(-4000)))
    child.once('error', () => resolve(false))
    child.once('close', (code) => {
      if (code === 0) return resolve(true)
      // pkexec: the user closed the dialog or may not install software.
      if (code === 126)
        return reject(Error('Flowmux was not updated. Installing needs an administrator password.'))
      console.error('Could not install the update', code, log)
      resolve(false)
    })
  })
}

function copy(source, target) {
  // Never follow a link or wait on a pipe that the caller put there.
  const { O_RDONLY, O_NOFOLLOW, O_NONBLOCK } = fs.constants
  const input = fs.openSync(source, O_RDONLY | O_NOFOLLOW | O_NONBLOCK)
  const info = fs.fstatSync(input)
  if (!info.isFile() || info.size > max) throw Error('Invalid installer size or type')
  const output = fs.openSync(target, 'wx', 0o600)
  const block = Buffer.alloc(1024 * 1024)
  for (let left = info.size, count; left > 0; left -= count) {
    count = fs.readSync(input, block, 0, Math.min(left, block.length), null)
    if (!count) throw Error('Incomplete installer')
    fs.writeSync(output, block, 0, count)
  }
  fs.closeSync(input)
  fs.closeSync(output)
}
async function installAsRoot(source) {
  const name = path.basename(source)
  if (name !== filename(packageVersion(name), 'linux')) throw Error('Unexpected package ' + name)
  const work = fs.mkdtempSync('/var/tmp/flowmux-update-')
  try {
    const file = path.join(work, name)
    for (const suffix of ['', '.sig']) copy(source + suffix, file + suffix)
    const key = JSON.parse(fs.readFileSync(path.join(__dirname, 'package.json'), 'utf8')).updateKey
    if (!key || !crypto.verify(null, await payload(file), key, fs.readFileSync(file + '.sig')))
      throw Error('Flowmux Desktop installer signature verification failed')
    // Collect the output here. Flowmux can quit, and a closed pipe must not stop apt.
    const apt = spawnSync(
      '/usr/bin/apt-get',
      ['install', '-y', '--no-remove', '--allow-downgrades', '-o', 'DPkg::Lock::Timeout=120', file],
      { stdio: ['ignore', 'ignore', 'pipe'], encoding: 'utf8', maxBuffer: Infinity },
    )
    if (apt.status !== 0) throw Error('apt-get failed: ' + (apt.error?.message || apt.stderr))
  } finally {
    fs.rmSync(work, { recursive: true, force: true })
  }
}
module.exports = { available, install, helper }
if (require.main === module)
  installAsRoot(path.resolve(process.argv[2] || '')).catch((e) => {
    // pkexec reports its own results as 126 and 127.
    process.exitCode = 1
    console.error(e.message)
  })
