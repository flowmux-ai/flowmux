// SPDX-License-Identifier: GPL-3.0-or-later
const { execFile } = require('node:child_process')
const { binary } = require('./transport.cjs')
const { contains } = require('./ssh-ports.cjs')

// A short-lived process isolates keyring prompts from both UI and PTY traffic.
// Credentials, key contents and launch commands are never passed as arguments.
function keyring(profile, value) {
  return new Promise((resolve, reject) => {
    const child = execFile(
      binary(),
      ['--ssh-history', profile],
      {
        windowsHide: true,
        timeout: 20000,
        maxBuffer: 65536,
      },
      (err, out) => {
        if (err)
          return reject(
            Error('SSH history unavailable. Unlock or enable your system keyring and try again.'),
          )
        try {
          resolve(out ? JSON.parse(out) : null)
        } catch {
          reject(Error('Saved SSH history is invalid.'))
        }
      },
    )
    child.stdin.on('error', () => {})
    child.stdin.end(value ? JSON.stringify(value) : '')
  })
}
function sshHistory(profile, access = keyring, report = () => {}) {
  let queue = Promise.resolve()
  function ordered(value) {
    const next = queue.then(() => access(profile, value))
    queue = next.catch(() => {})
    return next
  }
  return {
    read: () => ordered(),
    update(previous, layout) {
      if (!previous || !layout.ssh_ready?.length) return
      for (const id of layout.ssh_ready) {
        if (previous.ssh_ready?.includes(id)) continue
        const w = layout.spaces.find((w) => w.ssh && contains(w.root, id))
        if (!w || typeof w.ssh === 'string' || previous.ssh_ready?.some((t) => contains(w.root, t)))
          continue
        ordered({ name: w.name === w.ssh.host ? null : w.name, ssh: w.ssh }).catch(() =>
          report(
            'Connected, but settings were not remembered. Unlock or enable your system keyring and try again.',
          ),
        )
      }
    },
  }
}
module.exports = { sshHistory, keyring }
