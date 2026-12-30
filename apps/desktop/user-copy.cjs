// SPDX-License-Identifier: GPL-3.0-or-later
// Replace a copy that the user owns with a verified release package. On Linux,
// install.sh and the launcher from the GTK updater keep those copies in
// ~/.local/share/flowmux. On macOS it is Flowmux.app. The package in /opt belongs
// to dpkg, see deb-update.cjs.
// A running window still loads files from its own directory, so the new files
// wait beside it and move in when Flowmux quits.
const fs = require('node:fs')
const fsp = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { spawn, execFile, execFileSync } = require('node:child_process')
const run = require('node:util').promisify(execFile)
const dpkg = '/usr/bin/dpkg-deb'
const mac = process.platform === 'darwin'

const dataRoot = () =>
  path.join(process.env.XDG_DATA_HOME || path.join(os.homedir(), '.local/share'), 'flowmux')

// Remember the directory this process started from. install.sh can replace it
// while Flowmux runs, and an update must not overwrite that newer copy.
function userCopy(executable, root = dataRoot()) {
  if (mac) return macCopy(executable)
  const app = path.dirname(executable)
  try {
    if (path.dirname(app) !== fs.realpathSync(root)) return
    if (!/^(app|desktop-[0-9a-f]{64})$/.test(path.basename(app))) return
    for (const dir of [path.dirname(app), app]) fs.accessSync(dir, fs.constants.W_OK)
    fs.accessSync(dpkg, fs.constants.X_OK)
    return { app, executable, ino: fs.lstatSync(app).ino }
  } catch {}
}
// Finder, the Dock and macOS permissions refer to the bundle, so only its
// Contents move. A mounted disk image is read-only and does not qualify.
function macCopy(executable) {
  const bundle = path.resolve(executable, '../../..')
  const app = path.join(bundle, 'Contents')
  try {
    if (!/^flowmux\.app$/i.test(path.basename(bundle)) || fs.lstatSync(bundle).isSymbolicLink())
      return
    for (const dir of [path.dirname(bundle), bundle]) fs.accessSync(dir, fs.constants.W_OK)
    return { app, bundle, executable, ino: fs.lstatSync(app).ino }
  } catch {}
}
// The directories for a waiting and a replaced version start with these paths.
const prefix = ({ app, bundle }) => '.' + path.basename(bundle || app) + '.next-'
const waiting = (copy) =>
  path.join(path.dirname(copy.bundle || copy.app), prefix(copy) + copy.ino)
const retained = ({ app, bundle }) =>
  bundle
    ? path.join(path.dirname(bundle), '.' + path.basename(bundle) + '.previous.')
    : path.join(path.dirname(app), '.app.previous.')
const replaced = ({ app, ino }) => fs.lstatSync(app).ino !== ino

// The caller has verified the package signature and removes its directory later.
// Returns false if this Mac does not let Flowmux replace itself.
async function stage(copy, deb, target) {
  if (mac) return stageMac(copy, deb, target)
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
async function stageMac(copy, dmg, target) {
  const script = [__dirname, path.join(__dirname, '../../scripts')]
    .map((dir) => path.join(dir, 'update-macos-dmg.sh'))
    .find((file) => fs.existsSync(file))
  try {
    // macOS can protect an app from changes although its file modes allow them.
    fs.rmdirSync(fs.mkdtempSync(path.join(copy.bundle, '.update-')))
    if (replaced(copy)) throw Error('Another installer replaced this copy')
    await run('/bin/sh', [script, dmg, copy.bundle, target, waiting(copy)])
  } catch (e) {
    console.error('Could not prepare the update', e.stderr || e.message)
    return false
  }
}

// Another profile can have its own app open from the same copy. The chat host
// runs from the same executable and outlives the app, but does not count.
function shared({ executable }) {
  const app = (pid, command) =>
    Number(pid) !== process.pid && !/--type=|[\\/]chat-host\.cjs/.test(command)
  if (mac)
    return execFileSync('/bin/ps', ['-axo', 'pid=,command='], { encoding: 'utf8' })
      .split('\n')
      .map((line) => /^\s*(\d+) (.*)$/.exec(line))
      .some((m) => m && (m[2] + ' ').startsWith(executable + ' ') && app(m[1], m[2]))
  return fs.readdirSync('/proc').some((pid) => {
    try {
      return (
        /^\d+$/.test(pid) &&
        fs.readlinkSync('/proc/' + pid + '/exe') === executable &&
        app(pid, fs.readFileSync('/proc/' + pid + '/cmdline', 'latin1'))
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
  const next = copy.bundle ? path.join(waiting(copy), 'Contents') : waiting(copy)
  if (!fs.existsSync(next) || replaced(copy) || shared(copy)) return false
  const previous = path.join(fs.mkdtempSync(retained(copy)), copy.bundle ? 'Contents' : 'app')
  fs.renameSync(copy.app, previous)
  try {
    fs.renameSync(next, copy.app)
  } catch (e) {
    fs.renameSync(previous, copy.app)
    throw e
  }
  if (copy.bundle) fs.rmdirSync(waiting(copy))
  refreshShims(path.join(copy.app, copy.bundle ? 'MacOS' : 'resources/app/bin/cli', 'flowmuxctl'))
  return true
}
// As install.sh does: agent wrappers must match the installed CLI.
function refreshShims(cli) {
  spawn(cli, ['hooks', 'refresh-shims'], { detached: true, stdio: 'ignore' })
    .on('error', () => {})
    .unref()
}

// Remove copies that no process runs from, and leftovers of interrupted updates.
// On macOS update-macos-dmg.sh does this before it prepares the next version.
async function tidy(copy) {
  if (mac) return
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
module.exports = { userCopy, stage, apply, tidy, refreshShims }
