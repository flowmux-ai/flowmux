// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { execFile } = require('node:child_process')

async function localFile(cwd, name, missing = false) {
  const root = await fs.realpath(cwd)
  const file = path.resolve(cwd, name)
  const parent = await fs.realpath(path.dirname(file))
  const target = path.join(parent, path.basename(file))
  const rel = path.relative(root, target)
  if (!rel || path.isAbsolute(rel) || rel.split(path.sep).some(p => p === '..' || p.toLowerCase() === '.git'))
    throw Error('Choose a file inside the chat project.')
  const stat = await fs.lstat(target).catch(error => {
    if (missing && error.code === 'ENOENT') return null
    throw error
  })
  if (stat && !stat.isFile()) throw Error('Choose a regular file.')
  return { target, stat }
}

// Agents append #L12 or :12:3 to a file, or a heading to a Markdown file.
function fileAndLine(name) {
  name = name.replace(/^~(?=[\\/])/, () => os.homedir())
  const match = /(?:#L(\d+)(?:-?[LC]?\d+)?|:(\d+)(?::\d+)?|(?<=\.(?:md|markdown|mdown))(#[^\\/]*))$/i.exec(name)
  return { file: match ? name.slice(0, match.index) : name, line: Number(match?.[1] || match?.[2]) || null, heading: match?.[3] || '' }
}
async function linkedFile(cwd, name) {
  const found = fileAndLine(name)
  return { ...found, file: (await localFile(cwd, found.file)).target }
}
// Only for display. Opening a file still checks that it is inside the project.
async function existingFiles(cwd, names) {
  const found = await Promise.all(names.slice(0, 200).map(async (name) => {
    // Looking up a network share could send the user's credentials to it.
    if (typeof name !== 'string' || /^[\\/]{2}/.test(name)) return false
    return fs.stat(path.resolve(cwd, fileAndLine(name).file)).then(stat => stat.isFile(), () => false)
  }))
  return names.filter((_, i) => found[i])
}

async function readEdit(cwd, name) {
  const { target, stat } = await localFile(cwd, name, true)
  if (!stat) return { target, text: null }
  if (stat.size > 4 * 1024 * 1024 || stat.nlink !== 1) throw Error('Cannot safely undo this file.')
  const bytes = await fs.readFile(target)
  if (bytes.includes(0) || !require('node:buffer').isUtf8(bytes)) throw Error('Expected UTF-8 text.')
  return { target, text: bytes.toString(), stat }
}

// Only provider-reported edits from the observed turn can reach the writer.
async function undo(cwd, name, diffs, confirm) {
  const before = await readEdit(cwd, name)
  const result = await new Promise((resolve, reject) => {
    const child = execFile(require('./transport.cjs').binary(), ['--reverse-chat-diff'],
      { maxBuffer: 32 * 1024 * 1024, timeout: 5000, windowsHide: true },
      (error, out, stderr) => error ? reject(Error(stderr.trim() || error.message)) : resolve(out))
    child.stdin.on('error', reject)
    child.stdin.end(JSON.stringify([before.text ?? '', diffs]))
  })
  const text = JSON.parse(result)
  if (text === before.text) throw Error('No changes to undo.')
  if (!(await confirm(before.target, text === null))) return false
  const temp = before.target + '.' + randomUUID()
  try {
    if (text !== null) await fs.writeFile(temp, text, { flag: 'wx', mode: before.stat?.mode ?? 0o600 })
    const after = await readEdit(cwd, name)
    if (before.target !== after.target || before.text !== after.text || before.stat?.ino !== after.stat?.ino)
      throw Error('The file changed while waiting for confirmation.')
    if (text === null) await fs.unlink(after.target)
    else if (!after.stat)
      await fs.link(temp, after.target).catch((e) => {
        if (!require('./file-operations.cjs').linkUnsupported(e)) throw e
        return fs.copyFile(temp, after.target, fs.constants.COPYFILE_EXCL)
      })
    else await fs.rename(temp, after.target)
    return true
  } finally {
    await fs.rm(temp, { force: true })
  }
}
module.exports = { localFile, linkedFile, existingFiles, undo }
