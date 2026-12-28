// SPDX-License-Identifier: GPL-3.0-or-later
// Paths that a local terminal printed. They open in the same tabs as in Files.
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')

// The existing, readable file that `text` names, or null.
async function terminalFile(cwd, text) {
  // Looking up a network share could send the user's credentials to it.
  if (typeof text !== 'string' || !text || text.length > 8192 || /^[\\/]{2}|[\x00-\x1f]/.test(text)) return null
  const name = text.replace(/(?::\d+(?::\d+)?|#L\d+(?:-L?\d+)?)$/, '').replace(/^~(?=[\\/])/, () => os.homedir())
  const file = path.resolve(cwd, name)
  try {
    if (!(await fs.stat(file)).isFile()) return null
    await fs.access(file, fs.constants.R_OK)
    const real = await fs.realpath(file)
    const q = { op: 'fileKind', path: real }
    if ((await require('./project.cjs').project(path.dirname(real), q)) === 'binary') return null
    return (await fs.lstat(file)).isSymbolicLink() ? real : file
  } catch {
    return null
  }
}
const terminalFiles = (cwd, names) =>
  Promise.all(names.slice(0, 16).map((name) => terminalFile(cwd, name)))
module.exports = { terminalFile, terminalFiles }
