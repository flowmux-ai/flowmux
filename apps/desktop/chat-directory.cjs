// SPDX-License-Identifier: GPL-3.0-or-later
// Resolve the Add Chat working directory as new_chat.rs chat_directory does:
// `~` is the home folder, a relative path starts at the pane's folder, and
// only an existing directory is accepted.
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')

async function chatDirectory(text, initial, home = os.homedir()) {
  if (typeof text !== 'string') return null
  let target
  if (text === '~' || text.startsWith('~/')) target = path.join(home, text.slice(2))
  else if (initial && text === initial) target = initial
  else if (path.isAbsolute(text)) target = text
  else if (text && initial && path.isAbsolute(initial)) target = path.join(initial, text)
  else return null
  try {
    const real = await fs.realpath(target)
    return (await fs.stat(real)).isDirectory() ? real : null
  } catch {
    return null
  }
}
module.exports = { chatDirectory }
