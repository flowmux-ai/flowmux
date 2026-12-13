// SPDX-License-Identifier: GPL-3.0-or-later
// Read just the client's identification. No authentication, host keys or remote shell.
const net = require('node:net')
const path = require('node:path')
const fs = require('node:fs/promises')
const { once } = require('node:events')

module.exports = async function loopback(folder) {
  const config_file = path.join(folder, 'ssh test config')
  await fs.writeFile(config_file, 'Host *\n  BatchMode yes\n  ConnectTimeout 5\n', { mode: 0o600 })
  const attempts = []
  const sockets = new Set()
  const server = net.createServer((socket) => {
    sockets.add(socket)
    socket.on('close', () => sockets.delete(socket))
    socket.on('error', () => socket.destroy())
    socket.setTimeout(10000, () => socket.destroy())
    let banner = ''
    socket.on('data', (data) => {
      banner += data.toString()
      if (banner.includes('\n')) {
        socket.removeAllListeners('data')
        attempts.push({ banner, socket })
      }
    })
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  return {
    ssh: {
      host: '127.0.0.1',
      config_file,
      port: server.address().port,
      cwd: "/srv/it's here",
      tmux: true,
    },
    attempts,
    close() {
      for (const socket of sockets) socket.destroy()
      server.close()
    },
  }
}
