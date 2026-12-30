// SPDX-License-Identifier: GPL-3.0-or-later
// Replace a per-user Linux copy with a verified release package. install.sh and
// the launcher from the GTK updater keep those copies in ~/.local/share/flowmux.
// The package in /opt belongs to dpkg and never comes here.
// A running window still loads files from its own directory, so the new files
// wait beside it and move in when Flowmux quits.
const fs = require('node:fs')
const fsp = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { spawn, execFile } = require('node:child_process')
const run = require('node:util').promisify(execFile)
const dpkg = '/usr/bin/dpkg-deb'

const dataRoot = () =>
  path.join(process.env.XDG_DATA_HOME || path.join(os.homedir(), '.local/share'), 'flowmux')

// Remember the directory this process started from. install.sh can replace it
// while Flowmux runs, and an update must not overwrite that newer copy.
function userCopy(executable, root = dataRoot()) {
  const app = path.dirname(executable)
  try {
    if (path.dirname(app) !== fs.realpathSync(root)) return
    if (!/^(app|desktop-[0-9a-f]{64})$/.test(path.basename(app))) return
    for (const dir of [path.dirname(app), app]) fs.accessSync(dir, fs.constants.W_OK)
    fs.accessSync(dpkg, fs.constants.X_OK)
    return { app, ino: fs.lstatSync(app).ino }
  } catch {}
}
const prefix = ({ app }) => '.' + path.basename(app) + '.next-'
const waiting = (copy) => path.join(path.dirname(copy.app), prefix(copy) + copy.ino)
const replaced = ({ app, ino }) => fs.lstatSync(app).ino !== ino

// The caller has verified the package signature and removes its directory later.
async function stage(copy, deb, target) {
  const out = path.join(path.dirname(deb), 'files')
  await run(dpkg, ['-x', deb, out])
  const fresh = path.join(out, 'opt/flowmux')
  const info = JSON.parse(await fsp.readFile(path.join(fresh, 'resources/app/package.json'), 'utf8'))
  if (info.name !== 'flowmux-desktop' || info.version !== target)
    throw Error('Unexpected Flowmux package contents')
  await fsp.access(path.join(fresh, 'flowmux-desktop'), fs.constants.X_OK)
  if (replaced(copy))
    throw Error('Another installer replaced this copy. Restart Flowmux, then check again.')
  // Renames keep a quit at any point from finding half a copy.
  await fsp.rename(waiting(copy), path.join(out, 'superseded')).catch((e) => {
    if (e.code !== 'ENOENT') throw e
  })
  await fsp.rename(fresh, waiting(copy))
}

// Another profile can have its own app open from the same copy.
function shared({ app }) {
  const executable = path.join(app, 'flowmux-desktop')
  return fs.readdirSync('/proc').some((pid) => {
    if (!/^\d+$/.test(pid) || Number(pid) === process.pid) return false
    try {
      return (
        fs.readlinkSync('/proc/' + pid + '/exe') === executable &&
        !fs.readFileSync('/proc/' + pid + '/cmdline', 'latin1').includes('--type=')
      )
    } catch {
      return false
    }
  })
}

// Returns true once the staged version is in place. The last app to quit moves
// it in. Background processes from this copy, such as the Agent Host, keep
// their files in the previous directory.
function apply(copy) {
  const next = waiting(copy)
  if (!fs.existsSync(next) || replaced(copy) || shared(copy)) return false
  const previous = path.join(
    fs.mkdtempSync(path.join(path.dirname(copy.app), '.app.previous.')),
    'app',
  )
  fs.renameSync(copy.app, previous)
  try {
    fs.renameSync(next, copy.app)
  } catch (e) {
    fs.renameSync(previous, copy.app)
    throw e
  }
  // As install.sh does: agent wrappers must match the installed CLI.
  spawn(path.join(copy.app, 'resources/app/bin/cli/flowmuxctl'), ['hooks', 'refresh-shims'], {
    detached: true,
    stdio: 'ignore',
  })
    .on('error', () => {})
    .unref()
  return true
}

// Remove copies that no process runs from, and leftovers of interrupted updates.
async function tidy(copy) {
  const root = path.dirname(copy.app)
  const running = []
  for (const pid of await fsp.readdir('/proc'))
    if (/^\d+$/.test(pid)) running.push(await fsp.readlink('/proc/' + pid + '/exe').catch(() => ''))
  for (const name of await fsp.readdir(root)) {
    const dir = path.join(root, name)
    const stale = name.startsWith('.app.previous.')
      ? !running.some((exe) => exe.startsWith(dir + '/'))
      : name.startsWith(prefix(copy))
        ? dir !== waiting(copy)
        : name.startsWith('flowmux-install-') &&
          Date.now() - (await fsp.stat(dir)).mtimeMs > 24 * 60 * 60 * 1000
    if (stale) await fsp.rm(dir, { recursive: true, force: true })
  }
}
module.exports = { userCopy, stage, apply, tidy }
