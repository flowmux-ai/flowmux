// SPDX-License-Identifier: GPL-3.0-or-later
// Linux side of the opt-in SSH test, also invoked through WSL. Keep the
// fixture alive until the parent closes stdin, including across host restart.
const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const { execFileSync } = require('node:child_process')
const os = require('node:os')
const path = require('node:path')
const readline = require('node:readline')

async function serve() {
  assert.equal(process.platform, 'linux')
  assert.notEqual(process.getuid(), 0)
  const lines = readline.createInterface({ input: process.stdin })[Symbol.asyncIterator]()
  const { key, base } = JSON.parse((await lines.next()).value)
  assert.match(key, /^ssh-ed25519 [a-zA-Z0-9+/=]+$/)
  const root = await fs.mkdtemp(path.join(base || os.tmpdir(), 'fm-ssh-'))
  const socket = path.join(root, 'tmux-' + process.getuid(), 'default')
  const preview = require('node:http').createServer((req, res) =>
    res.end(
      '<title>Flowmux SSH preview</title><main style="font:16px system-ui;margin:3rem"><h1>Flowmux SSH preview</h1><p>Response from the isolated Linux test server.</p></main>',
    ),
  )
  try {
    preview.listen(0, '127.0.0.1')
    await require('node:events').once(preview, 'listening')
    const remote_port = preview.address().port
    assert.match(root, /^\/[\w./-]+$/)
    const cwd = path.join(root, "team's project")
    await fs.mkdir(cwd)
    await fs.writeFile(path.join(root, '.hushlogin'), '')
    execFileSync('ssh-keygen', ['-q', '-t', 'ed25519', '-N', '', '-f', 'host'], { cwd: root })
    await fs.writeFile(root + '/authorized_keys', key + '\n', { mode: 0o600 })
    await fs.writeFile(
      root + '/server',
      [
        'HostKey ' + root + '/host',
        'AuthorizedKeysFile ' + root + '/authorized_keys',
        'AuthenticationMethods publickey',
        'PermitRootLogin no',
        'AllowTcpForwarding local',
        'AllowStreamLocalForwarding no',
        'PermitOpen 127.0.0.1:' + remote_port,
        'PermitUserRC no',
        'PrintMotd no',
        'ForceCommand env HOME=' +
          root +
          ' TMUX_TMPDIR=' +
          root +
          ' SHELL=/bin/sh /bin/sh -c "$SSH_ORIGINAL_COMMAND"',
        '',
      ].join('\n'),
    )
    console.log(
      JSON.stringify({
        cwd,
        remote_port,
        root,
        socket,
        user: os.userInfo().username,
        hostKey: await fs.readFile(root + '/host.pub', 'utf8'),
      }),
    )
    await lines.next()
  } finally {
    preview.closeAllConnections()
    preview.close()
    // Only address this fixture's socket, never the user's tmux server.
    try {
      execFileSync('tmux', ['-S', socket, 'kill-server'], { stdio: 'ignore' })
    } catch {}
    await fs.rm(root, { recursive: true, force: true })
  }
}
serve().catch((error) => {
  console.error(error)
  process.exitCode = 1
  process.stdin.destroy()
})
