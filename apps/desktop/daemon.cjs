// SPDX-License-Identifier: GPL-3.0-or-later
// The profile's Electron single-instance lock serializes initial startup.
// Only the PTY host receives the key. Its child shells inherit the CLI
// endpoint, never the authenticated control channel or the profile key.
const fs = require('node:fs'),
  path = require('node:path'),
  os = require('node:os')
const { createHmac, randomBytes, randomUUID, timingSafeEqual } = require('node:crypto')
const net = require('node:net')
const { binary, decode, launch } = require('./transport.cjs')
const { renameAtomic } = require('./profile.cjs')
const windows = process.platform === 'win32'
function alive(pid) {
  if (!Number.isSafeInteger(pid) || pid <= 0) return false
  try {
    process.kill(pid, 0)
    return true
  } catch (e) {
    return e.code !== 'ESRCH'
  }
}
// The PID can be reused across restarts. A failed probe is inconclusive:
// preserve a possible live session and let the authenticated handshake decide.
function identity(pid) {
  try {
    return (
      require('node:child_process')
        .execFileSync(binary(), ['--process-identity', String(pid)], {
          encoding: 'utf8',
          windowsHide: true,
          timeout: 5000,
          stdio: ['ignore', 'pipe', 'ignore'],
        })
        .trim() || undefined
    )
  } catch {
    return undefined
  }
}
function addresses(id) {
  if (!/^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(id))
    throw Error('Invalid session marker')
  if (windows)
    return { endpoint: '\\\\.\\pipe\\flowmux-pty-' + id, control: '\\\\.\\pipe\\flowmux-' + id }
  const dir = path.join(os.tmpdir(), 'flowmux-' + id)
  return { dir, endpoint: path.join(dir, 'host'), control: path.join(dir, 'cli') }
}
function gatewayEndpoint(control) {
  if (!control) return undefined
  return windows
    ? control.replace('\\pipe\\flowmux-', '\\pipe\\flowmux-origin-')
    : path.join(path.dirname(control), 'origin')
}
function privateDirectory(dir) {
  const s = fs.lstatSync(dir)
  if (!s.isDirectory() || s.uid !== process.getuid() || (s.mode & 0o077) !== 0)
    throw Error('Unsafe socket directory')
}
function clearSocket(name) {
  const s = fs.lstatSync(name, { throwIfNoEntry: false })
  if (s?.isSocket() && s.uid === process.getuid()) fs.unlinkSync(name)
}
function cleanup(record) {
  if (!record || windows) return
  const { dir, endpoint, control } = addresses(record.id)
  if (!fs.existsSync(dir)) return
  privateDirectory(dir)
  clearSocket(endpoint)
  clearSocket(control)
  clearSocket(path.join(dir,'origin'))
  try {
    fs.rmdirSync(dir)
  } catch {}
}
function profileHost(profile) {
  const marker = path.join(profile, 'desktop-host.json')
  let record, lostHost = false
  if (fs.existsSync(marker)) {
    try {
      record = JSON.parse(fs.readFileSync(marker, 'utf8'))
      addresses(record.id)
    } catch (e) {
      // A power loss can truncate the marker. It cannot identify a host anymore.
      console.warn('Ignoring a damaged session marker:', e.message)
      record = null
      lostHost = true
    }
  }
  if (record) {
    const running = alive(record.pid)
    const current = record.identity && running && identity(record.pid)
    // Legacy markers have no birth timestamp. A reboot can remove their
    // entire private socket directory while the PID is already in use again.
    const missing =
      !windows &&
      !record.identity &&
      !fs.lstatSync(addresses(record.id).dir, { throwIfNoEntry: false })
    if (!running || missing || (current && current !== record.identity)) {
      cleanup(record)
      lostHost = true
      record = null
    }
  }
  const resume = !!record
  if (!record) record = { id: randomUUID(), key: randomBytes(32).toString('hex') }
  const { dir, endpoint, control } = addresses(record.id)
  if (!/^[a-f0-9]{64}$/.test(record.key)) throw Error('Invalid session key')
  if (!windows) {
    if (!resume) fs.mkdirSync(dir, { mode: 0o700 })
    privateDirectory(dir)
    clearSocket(control)
  }
  // Never give a shell the profile key used to authenticate the PTY host.
  // Windows named pipes need a separate capability for terminal interaction.
  const cliToken = windows
    ? createHmac('sha256', record.key).update('terminal-cli').digest('hex')
    : undefined
  function connect(cwd, onMessage, onExit, env) {
    let finished = false,
      ready = false,
      closing = false,
      channel,
      timer
    const waitForExit = async () => {
      for (let i = 0; i < 100 && alive(record.pid); i++)
        await new Promise((resolve) => setTimeout(resolve, 30))
      if (alive(record.pid)) return
      try {
        if (JSON.parse(fs.readFileSync(marker, 'utf8')).id !== record.id) return
        cleanup(record)
        fs.unlinkSync(marker)
      } catch (e) {
        if (e.code !== 'ENOENT') console.warn('Cannot retire session marker:', e.message)
      }
    }
    let stopped
    const pending = []
    // WSL and laptop clocks can jump while a profile starts or reattaches.
    const deadline = performance.now() + 10000
    const consume = decode((event) => {
      if (finished) return
      onMessage(event)
      // The host exits after publishing the last empty layout. Stop sending
      // terminal acknowledgements and release the socket before it shuts down.
      if (event.spaces?.length === 0 && !event.keep_open) finish()
    })
    function finish(error) {
      if (finished) return
      finished = true
      clearTimeout(timer)
      channel?.destroy()
      if (error && !closing) onMessage({ error: error.message })
      onExit(error ? 1 : 0)
    }
    if (!resume) {
      const child = launch(
        cwd,
        {
          ...env,
          FLOWMUX_DESKTOP_SOCKET: control,
          FLOWMUX_DESKTOP_ENDPOINT: endpoint,
          FLOWMUX_DESKTOP_SECRET: record.key,
          FLOWMUX_DESKTOP_CLI_TOKEN: cliToken,
        },
        true,
      )
      child.on('error', finish)
      child.once('exit', (code) => {
        if (!ready && !finished)
          finish(Error('Terminal daemon exited during startup (' + code + ')'))
      })
      child.unref()
      if (!child.pid) throw Error('Failed to start terminal daemon')
      record.pid = child.pid
      record.identity = identity(child.pid)
      const tmp = marker + '.' + record.id
      fs.writeFileSync(tmp, JSON.stringify(record), { mode: 0o600, flag: 'wx' })
      renameAtomic(tmp, marker)
    }
    function attempt() {
      if (finished) return
      if (performance.now() > deadline)
        return finish(
          Error('Cannot reconnect to the running Flowmux host. The session was preserved.'),
        )
      const socket = (channel = net.connect(endpoint))
      const challenge = randomBytes(32)
      let proof = Buffer.alloc(0),
        error
      socket.setTimeout(4500, () => socket.destroy(Error('Terminal daemon handshake timed out')))
      socket.on('connect', () => socket.write(challenge))
      socket.on('error', (e) => {
        error = e
      })
      socket.on('close', () => {
        if (finished) return
        if (
          !ready &&
          ['ENOENT', 'ECONNREFUSED', 'EBUSY', 'EPIPE', 'ECONNRESET'].includes(error?.code) &&
          alive(record.pid)
        ) {
          timer = setTimeout(attempt, 70)
        } else if (closing) finish(error)
        // A normal exit publishes an empty layout first, which finishes above.
        else
          finish(
            error ||
              Error(ready ? 'The terminal host stopped unexpectedly.' : 'No terminal host response'),
          )
      })
      socket.on('data', (chunk) => {
        try {
          if (ready) return consume(chunk)
          proof = Buffer.concat([proof, chunk])
          if (proof.length < 48) return
          const sign = (role) =>
            createHmac('sha256', record.key)
              .update(role)
              .update(challenge)
              .update(proof.subarray(0, 16))
              .digest()
          if (!timingSafeEqual(sign('host'), proof.subarray(16, 48)))
            throw Error('Unexpected terminal host identity')
          socket.setTimeout(0)
          socket.write(sign('desktop'))
          ready = true
          if (resume)
            socket.write(
              JSON.stringify({ op: 'shell', path: env.FLOWMUX_DESKTOP_SHELL || null }) + '\n',
            )
          for (const line of pending) socket.write(line)
          pending.length = 0
          if (closing) socket.end('{"op":"shutdown"}\n')
          if (proof.length > 48) consume(proof.subarray(48))
        } catch (e) {
          finish(e)
        }
      })
    }
    attempt()
    return {
      pid: record.pid,
      send(msg) {
        if (finished || closing) return
        const line = JSON.stringify(msg) + '\n'
        if (ready) channel.write(line)
        else if (pending.length < 128) pending.push(line)
      },
      close() {
        if (!finished && !closing) {
          closing = true
          if (ready) channel.end('{"op":"shutdown"}\n')
        }
        return (stopped ??= waitForExit())
      },
      detach() {
        if (!finished) {
          finished = true
          clearTimeout(timer)
          channel?.destroy()
        }
      },
    }
  }
  return { control, gateway: gatewayEndpoint(control), connect, resume, lostHost, cliToken }
}
module.exports = { profileHost }
