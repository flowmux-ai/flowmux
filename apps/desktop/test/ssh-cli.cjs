// SPDX-License-Identifier: GPL-3.0-or-later
const path = require('node:path')
module.exports = (connection) => {
  const cli = process.env.FLOWMUX_TEST_CLI
  if (!cli || process.platform === 'win32') return
  const endpoint = path.join(path.dirname(connection.control), 'origin')
  return async (...args) =>
    JSON.parse(
      (
        await require('node:util').promisify(require('node:child_process').execFile)(
          cli,
          ['--json', 'ssh', ...args],
          {
            env: { ...process.env, FLOWMUX_SOCKET_PATH: endpoint },
            timeout: 30000,
          },
        )
      ).stdout,
    ).ssh.value
}
