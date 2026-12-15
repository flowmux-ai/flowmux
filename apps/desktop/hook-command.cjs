// SPDX-License-Identifier: GPL-3.0-or-later
const path = require('node:path')

function windowsCommand(cli, agent, action) {
  if (!path.win32.isAbsolute(cli) || /["%$`!\x00-\x1f]/.test(cli))
    throw Error('Unsupported CLI path')
  return '"' + cli.replaceAll('\\', '/') + '" hooks ' + agent + ' ' + action
}
function windowsRegistration(command) {
  return typeof command === 'string'
    ? command.match(
        /^"([^"\r\n]+[\\/]flowmuxctl\.exe)" hooks (claude|codex|gemini|antigravity) ([a-z-]+)$/i,
      )
    : null
}
function owned(handler) {
  return (
    typeof handler?.command === 'string' &&
    (/\s#\s*flowmux-hook\s*$/.test(handler.command) || !!windowsRegistration(handler.command))
  )
}
module.exports = { windowsCommand, windowsRegistration, owned }
