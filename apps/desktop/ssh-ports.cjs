// SPDX-License-Identifier: GPL-3.0-or-later
const { spawn } = require('node:child_process')
const fs = require('node:fs')
const { randomUUID } = require('node:crypto')
const net = require('node:net')
const path = require('node:path')
const { read, save } = require('./profile.cjs')

const loopback = '127.0.0.1'
const validPort = (n) => Number.isInteger(n) && n > 0 && n < 65536
const failure =
  'Could not start SSH forwarding. Check the local port, host key and non-interactive SSH authentication.'
function validate(spec) {
  if (!validPort(spec.remote_port)) throw Error('Enter a valid remote port')
  if (spec.local_port != null && !validPort(spec.local_port))
    throw Error('Enter a valid local port')
  if (typeof spec.https !== 'boolean') throw Error('Invalid preview protocol')
}
function available(port) {
  return new Promise((resolve, reject) => {
    const server = net.createServer((s) => s.destroy())
    server.once('error', () => reject(Error('Local port is unavailable')))
    server.listen(port ?? 0, loopback, () => {
      const selected = server.address().port
      server.close(() => resolve(selected))
    })
  })
}

// The SSH workspace's tabs share one OpenSSH login through this socket. The
// host creates its private directory. Windows OpenSSH has no multiplexing.
function shared(workspace) {
  if (process.platform === 'win32' || typeof workspace !== 'string') return null
  const dir = '/tmp/flowmux-ssh-' + process.getuid()
  try {
    const stat = fs.lstatSync(dir)
    if (!stat.isDirectory() || stat.uid !== process.getuid() || stat.mode & 0o077) return null
  } catch {
    return null
  }
  return path.join(dir, workspace.slice(0, 13))
}

// Use one client per forward, never one per HTTP request. The remote command
// acknowledges login only after OpenSSH has acquired the local listener.
// End of stdin also releases the client when the desktop exits unexpectedly.
function start(target, spec, port, ended, workspace) {
  const control = shared(workspace)
  const exe =
    process.platform === 'win32'
      ? path.join(process.env.SystemRoot, 'System32', 'OpenSSH', 'ssh.exe')
      : '/usr/bin/ssh'
  const args = ['-T']
  for (const option of [
    'BatchMode=yes',
    'StrictHostKeyChecking=yes',
    'ExitOnForwardFailure=yes',
    'ClearAllForwardings=no',
    // Without a live master socket OpenSSH falls back to its own login.
    ...(control ? ['ControlMaster=no', 'ControlPath=' + control] : ['ControlPath=none']),
    'ForwardAgent=no',
    'ForwardX11=no',
    'PermitLocalCommand=no',
    'GatewayPorts=no',
    'ConnectTimeout=10',
    'ServerAliveInterval=15',
    'ServerAliveCountMax=2',
  ])
    args.push('-o', option)
  if (target.port) args.push('-p', String(target.port))
  if (target.identity_file) args.push('-i', target.identity_file)
  if (target.config_file) args.push('-F', target.config_file)
  const forward = loopback + ':' + port + ':' + loopback + ':' + spec.remote_port
  args.push(
    '-L',
    forward,
    '--',
    target.host.replace(/\[([^\]]+)\]$/, '$1'),
    "printf 'FlowmuxForwardReady\\n'; exec cat >/dev/null",
  )
  const child = spawn(exe, args, {
    windowsHide: true,
    stdio: ['pipe', 'pipe', 'ignore'],
    cwd: path.dirname(process.execPath),
  })
  child.stdin.on('error', () => {})
  function stop() {
    child.stdin.end()
    if (child.exitCode == null && !child.killed) child.kill()
    // A forward requested through the master outlives its client.
    if (control)
      spawn(exe, ['-F', '/dev/null', '-S', control, '-O', 'cancel', '-L', forward, '--', 'x'], {
        stdio: 'ignore',
      }).on('error', () => {})
  }
  const ready = new Promise((resolve, reject) => {
    let tail = ''
    const timer = setTimeout(() => {
      stop()
      reject(Error(failure))
    }, 15000)
    function finish() {
      clearTimeout(timer)
      reject(Error(failure))
      ended()
    }
    child.once('error', finish)
    child.once('exit', finish)
    function chunk(bytes) {
      tail += bytes.toString()
      if (tail.includes('FlowmuxForwardReady\n')) {
        clearTimeout(timer)
        child.stdout.off('data', chunk)
        child.stdout.resume()
        resolve()
      }
      tail = tail.slice(-32)
    }
    child.stdout.on('data', chunk)
  })
  return { ready, stop }
}

function contains(node, id) {
  return node.kind === 'leaf'
    ? node.content.surfaces.some((t) => t.id === id)
    : contains(node.first, id) || contains(node.second, id)
}
function ports(dir, retire, alert, resumed = () => {}, launch = start) {
  const file = path.join(dir, 'ssh-ports.json')
  const saved = read(file)
  const connected = new Map(),
    running = new Map()
  const list = (w) => (Array.isArray(saved[w]) ? saved[w] : [])
  // Preview URLs contain only the ID. A saved mapping keeps its identity
  // across disconnects, even while another workspace remains connected.
  function ownedElsewhere(w, id) {
    const job = running.get(id)
    return (
      (job && job.workspace !== w) ||
      Object.keys(saved).some((other) => other !== w && list(other).some((s) => s.id === id))
    )
  }
  function stop(id) {
    const job = running.get(id)
    if (!job) return
    running.delete(id)
    retire(id, job.workspace)
    job.stop()
  }
  async function activate(w, spec, restoring = false) {
    validate(spec)
    const session = connected.get(w)
    if (!session) throw Error('SSH is not connected')
    const local = await available(spec.local_port)
    if (restoring && !list(w).includes(spec)) return false
    if (ownedElsewhere(w, spec.id)) throw Error('Forward ID belongs to another workspace')
    if (connected.get(w) !== session || running.has(spec.id)) throw Error('Connection changed')
    const job = launch(
      session.target,
      spec,
      local,
      () => {
        if (running.get(spec.id) !== job) return
        running.delete(spec.id)
        if (job.port) {
          retire(spec.id, w)
          alert('SSH forwarding stopped for remote port ' + spec.remote_port)
        }
      },
      w,
    )
    job.workspace = w
    running.set(spec.id, job)
    try {
      await job.ready
      if (running.get(spec.id) !== job || connected.get(w) !== session)
        throw Error('Connection changed')
      job.port = local
      return true
    } catch (e) {
      if (running.get(spec.id) === job) stop(spec.id)
      throw e
    }
  }
  function update(layout) {
    const present = new Set()
    for (const w of layout.spaces) {
      if (!w.ssh || typeof w.ssh === 'string') continue
      present.add(w.id)
      const active = layout.ssh_ready?.some((id) => contains(w.root, id))
      if (!active) {
        connected.delete(w.id)
        continue
      }
      if (connected.has(w.id)) continue
      const session = { target: w.ssh }
      connected.set(w.id, session)
      ;(async () => {
        for (const spec of list(w.id)) {
          if (connected.get(w.id) !== session) break
          if (!list(w.id).includes(spec)) continue
          try {
            if (await activate(w.id, spec, true)) resumed(w.id, spec.id, resolve(w.id, spec.id))
          } catch (err) {
            if (connected.get(w.id) === session) alert(err.message)
          }
        }
      })()
    }
    for (const id of connected.keys()) if (!present.has(id)) connected.delete(id)
    for (const [id, job] of running) if (!connected.has(job.workspace)) stop(id)
    let dirty = false
    for (const w of Object.keys(saved)) {
      if (!present.has(w)) {
        delete saved[w]
        dirty = true
      }
    }
    if (dirty)
      try {
        save(file, saved)
      } catch {
        alert('Cannot save SSH ports')
      }
  }
  function resolve(w, id) {
    const job = running.get(id),
      spec = list(w).find((s) => s.id === id)
    if (!spec || !job?.port || job.workspace !== w) throw Error('Forward is not active')
    // GTK's preview reply names the origin without a trailing slash.
    return (spec.https ? 'https' : 'http') + '://' + loopback + ':' + job.port
  }
  async function request(w, q) {
    if (q.action === 'add') {
      // The CLI names its forward. As in GTK, repeating that request is a
      // no-op while it runs and restarts it once it has stopped.
      if (q.id != null && !/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(q.id))
        throw Error('Invalid forward ID')
      const spec = {
        id: q.id ?? randomUUID(),
        remote_port: q.remote_port,
        local_port: q.local_port ?? null,
        https: q.https,
      }
      validate(spec)
      if (!connected.has(w)) throw Error('SSH is not connected')
      if (ownedElsewhere(w, spec.id)) throw Error('Forward ID belongs to another workspace')
      const existing = list(w).find((s) => s.id === spec.id)
      if (existing && ['remote_port', 'local_port', 'https'].some((k) => existing[k] !== spec[k]))
        throw Error('Forward ID already belongs to a different mapping')
      if (!running.get(spec.id)?.port) await activate(w, existing ?? spec)
      const active = running.get(spec.id)
      if (!active?.port || active.workspace !== w) throw Error('Connection changed')
      if (existing) return request(w, { action: 'list' })
      const previous = list(w)
      saved[w] = [...previous, spec]
      try {
        save(file, saved)
      } catch (err) {
        saved[w] = previous
        stop(spec.id)
        throw err
      }
    } else if (q.action === 'remove') {
      const previous = list(w)
      if (!previous.some((s) => s.id === q.id)) throw Error('Forward not found')
      saved[w] = previous.filter((s) => s.id !== q.id)
      try {
        save(file, saved)
      } catch (err) {
        saved[w] = previous
        throw err
      }
      if (running.get(q.id)?.workspace === w) stop(q.id)
      else if (!ownedElsewhere(w, q.id)) retire(q.id, w)
    } else if (q.action !== 'list') throw Error('Unknown SSH port action')
    return list(w).map((s) => {
      const job = running.get(s.id)
      return { ...s, local_port: job?.workspace === w ? (job.port ?? null) : null }
    })
  }
  function close() {
    connected.clear()
    for (const id of running.keys()) stop(id)
  }
  return { update, request, resolve, close }
}
module.exports = { shared, ports, contains, start, validate }
