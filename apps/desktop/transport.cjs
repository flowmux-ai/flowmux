// SPDX-License-Identifier: GPL-3.0-or-later
const { spawn } = require('node:child_process')
const { join, resolve } = require('node:path')
const { existsSync } = require('node:fs')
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
  let pending = Buffer.alloc(0)
  return (chunk) => {
    pending = pending.length ? Buffer.concat([pending, chunk]) : chunk
    while (pending.length >= 4) {
      const size = pending.readUInt32LE(0)
      if (!size || size > 16 * 1024 * 1024) throw Error('Invalid host frame')
      if (pending.length < size + 4) return
      const frame = pending.subarray(4, size + 4)
      pending = pending.subarray(size + 4)
      if (frame[0] === 74) onMessage(JSON.parse(frame.toString('utf8', 1)))
      else if (frame[0] === 68 && frame.length >= 37)
        onMessage({ id: frame.toString('ascii', 1, 37), bytes: new Uint8Array(frame.subarray(37)) })
      else throw Error('Unknown host frame')
    }
  }
}
function connect(cwd, onMessage, onExit, env = process.env) {
  const file = binary()
  if (!file) throw Error('Build flowmux-desktop-host first. See apps/desktop/README.md.')
  const cli = join(__dirname, 'bin', 'cli')
  if (process.platform === 'win32' && existsSync(join(cli, 'flowmux.exe'))) {
    const key = Object.keys(env).find((k) => k.toUpperCase() === 'PATH') || 'Path'
    env = { ...env, [key]: [cli, env[key]].filter(Boolean).join(';') }
  }
  const child = spawn(file, [], { cwd, env, windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'] })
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
module.exports = { connect, decode }
