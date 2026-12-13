// SPDX-License-Identifier: GPL-3.0-or-later
// Server side of the opt-in SSH test on Linux, also invoked through WSL, or
// on macOS. Keep the fixture alive until the parent closes stdin, including
// across host restart.
const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const { execFileSync } = require('node:child_process')
const os = require('node:os')
const path = require('node:path')
const readline = require('node:readline')

const net = require('node:net')
const free = () =>
  new Promise((resolve) => {
    const s = net.createServer().listen(0, '127.0.0.1', () => {
      const { port } = s.address()
      s.close(() => resolve(port))
    })
  })
const listening = (port) =>
  new Promise((resolve) =>
    net
      .connect(port, '127.0.0.1', function () {
        this.destroy()
        resolve(true)
      })
      .on('error', () => resolve(false)),
  )
async function serve() {
  assert.ok(['linux', 'darwin'].includes(process.platform))
  // macOS sshd cannot start an audit session in inetd mode without root, so
  // it listens on a private loopback port there.
  const mac = process.platform === 'darwin'
  let sshd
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
    const port = mac ? await free() : undefined
    await fs.writeFile(
      root + '/server',
      [
        // The private root sits in the shared temporary directory.
        ...(mac
          ? [
              'Port ' + port,
              'ListenAddress 127.0.0.1',
              'UsePAM no',
              'PidFile none',
              'StrictModes no',
            ]
          : []),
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
    if (mac) {
      sshd = require('node:child_process').spawn(
        '/usr/sbin/sshd',
        ['-D', '-e', '-f', root + '/server'],
        {
          stdio: ['ignore', 'ignore', 'inherit'],
        },
      )
      for (let i = 0; i < 100 && !(await listening(port)); i++)
        await new Promise((r) => setTimeout(r, 50))
    }
    console.log(
      JSON.stringify({
        port,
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
    sshd?.kill()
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
