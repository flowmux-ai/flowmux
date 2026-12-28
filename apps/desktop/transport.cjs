// SPDX-License-Identifier: GPL-3.0-or-later
const { spawn } = require('node:child_process')
const { dirname, join, resolve } = require('node:path')
const { existsSync } = require('node:fs')
// User-wide memory pressure can make systemd-oomd select an unrelated scope.
// As in GTK, deprioritize only our own UI and broker, never the launching shell.
function avoidManagedOOM(prefix) {
  if (process.platform !== 'linux') return
  const unit = prefix + process.pid + '.scope'
  try {
    if (!require('node:fs').readFileSync('/proc/self/cgroup', 'utf8').trim().endsWith('/' + unit)) return
  } catch { return }
  require('node:child_process').execFile('systemctl',
    ['--user', 'set-property', '--runtime', unit, 'ManagedOOMPreference=avoid'],
    { timeout: 2000 }, () => {})
}
function binary() {
  const file = 'flowmux-desktop-host' + (process.platform === 'win32' ? '.exe' : '')
  const target = process.env.CARGO_TARGET_DIR || resolve(__dirname, '../../target')
  return (
    process.env.FLOWMUX_DESKTOP_HOST ||
    [join(__dirname, 'bin', file), join(target, 'release', file), join(target, 'debug', file)].find(
      existsSync,
    )
  )
}
// Length-prefix framing preserves arbitrary UTF-8 and VT sequences. Large data
// frames are never decoded into JSON or retained in the React state.
function decode(onMessage) {
  const header = Buffer.alloc(4)
  let target = header,
    used = 0
  return (chunk) => {
    let offset = 0
    while (offset < chunk.length) {
      const n = Math.min(target.length - used, chunk.length - offset)
      chunk.copy(target, used, offset, offset + n)
      used += n
      offset += n
      if (used < target.length) return
      used = 0
      if (target === header) {
        const size = header.readUInt32LE(0)
        if (!size || size > 16 * 1024 * 1024) throw Error('Invalid host frame')
        // A history frame can span dozens of socket reads. Allocate only once.
        target = Buffer.allocUnsafeSlow(size)
        continue
      }
      const frame = target
      target = header
      if (frame[0] === 74) onMessage(JSON.parse(frame.toString('utf8', 1)))
      else if ((frame[0] === 68 || frame[0] === 82) && frame.length >= 37)
        onMessage({
          id: frame.toString('ascii', 1, 37),
          bytes: new Uint8Array(frame.buffer, frame.byteOffset + 37, frame.length - 37),
          replay: frame[0] === 82,
        })
      else throw Error('Unknown host frame')
    }
  }
}
// A development host can live outside bin/. Its sibling CLI understands the
// same commands and IPC envelope, even if an older preview is still installed.
function cliDirectory(file = binary()) {
  const sibling = file && join(dirname(file), 'cli')
  return sibling && existsSync(join(sibling, 'flowmux.exe')) && existsSync(join(sibling, 'flowmuxctl.exe'))
    ? sibling
    : join(__dirname, 'bin', 'cli')
}
function bundledCli(file = binary()) {
  const windows = process.platform === 'win32'
  const exe = windows ? 'flowmux.exe' : 'flowmuxctl'
  if (file) {
    const dir = dirname(resolve(file))
    const staged = join(dir, 'cli', exe)
    if (existsSync(staged)) return { cli: staged, cliDir: dirname(staged) }
    const cli = join(dir, windows ? 'flowmux-desktop-ctl.exe' : exe)
    if (existsSync(cli)) return { cli, cliDir: dir, aliasDir: join(__dirname, 'dev-cli') }
  }
  const cliDir = join(__dirname, 'bin', 'cli')
  const cli = join(cliDir, exe)
  return existsSync(cli) ? { cli, cliDir } : {}
}
function launch(cwd, env, detached = false) {
  const file = binary()
  if (!file) throw Error('Build flowmux-desktop-host first. See apps/desktop/README.md.')
  const cli = cliDirectory(file)
  if (process.platform === 'win32') {
    env = {
      ...env,
      FLOWMUX_DESKTOP_SHELL: require('./shell.cjs').windowsShell(env, cwd),
      FLOWMUX_DESKTOP_CONPTY: join(__dirname, 'bin', 'conpty'),
    }
  }
  if (process.platform === 'win32' && existsSync(join(cli, 'flowmux.exe'))) {
    const key = Object.keys(env).find((k) => k.toUpperCase() === 'PATH') || 'Path'
    env = {
      ...env,
      FLOWMUX_DESKTOP_BUNDLED_CLI: join(cli, 'flowmux.exe'),
      [key]: [cli, env[key]].filter(Boolean).join(';'),
    }
  }
  return spawn(file, [], {
    cwd,
    env,
    detached,
    windowsHide: true,
    stdio: detached ? 'ignore' : ['pipe', 'pipe', 'inherit'],
  })
}
function connect(cwd, onMessage, onExit, env = process.env) {
  const child = launch(cwd, env)
  const consume = decode(onMessage)
  child.stdout.on('data', (b) => {
    try {
      consume(b)
    } catch (error) {
      onMessage({ error: error.message })
      child.stdin.end()
    }
  })
  child.stdin.on('error', (e) => {
    if (e.code !== 'EPIPE') onMessage({ error: e.message })
  })
  child.on('error', (e) => onMessage({ error: e.message }))
  child.on('close', onExit)
  return {
    pid: child.pid,
    send(msg) {
      if (child.stdin.writable) child.stdin.write(JSON.stringify(msg) + '\n')
    },
    close() {
      child.stdin.end()
    },
  }
}
module.exports = { connect, decode, launch, binary, cliDirectory, bundledCli, avoidManagedOOM }
