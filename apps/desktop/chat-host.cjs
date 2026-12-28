// SPDX-License-Identifier: GPL-3.0-or-later
// Unix only. Keep the provider pipes in a private process so a UI crash
// doesn't kill an in-flight turn. Never replay input or approval responses.
const net = require('node:net')
const fs = require('node:fs')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { spawn, execFile } = require('node:child_process')
const { once } = require('node:events')

async function agentExit(unit, signal) {
  const run = require('node:util').promisify(execFile)
  // Failed scopes retain their Result after the last PID and memory.events disappear.
  if (signal === 'SIGKILL') {
    try {
      const { stdout } = await run('systemctl', ['--user', 'show', '-p', 'Result', '--value', unit], { timeout: 2000 })
      if (stdout.trim() === 'oom-kill') {
        execFile('systemctl', ['--user', 'reset-failed', unit], { timeout: 2000 }, () => {})
        return true
      }
    } catch { /* No user manager or the scope was already collected. */ }
  }
  // A terminated provider can leave MCP children holding the pipes open.
  execFile('systemctl', ['--user', '--no-block', 'stop', unit], { timeout: 2000 }, () => {})
  return false
}

function scopedSpawn(dir, key, program, args, options) {
  if (process.platform !== 'linux') return spawn(program, args, options)
  const binary = require('./transport.cjs').binary()
  if (!binary) throw Error('Build flowmux-desktop-host first. See apps/desktop/README.md.')
  const child = spawn(path.resolve(binary), ['--chat-scope', key, program, ...args], {
    ...options,
    env: { ...options.env, FLOWMUX_DESKTOP_OPTIONS: path.join(dir, 'options.json') },
  })
  if (key !== 'host') child.once('exit', (code, signal) => {
    if (signal || code) child.oomKilled = agentExit('flowmux-chat-' + key + '.scope', signal)
  })
  return child
}

function agentLauncher(profile, fixture) {
  const launch = (program, args, opts) => scopedSpawn(profile, randomUUID(), program, args, opts)
  return fixture
    ? (program, args, opts) => require('./test/chat-fixture.cjs')(program, args, opts, launch)
    : launch
}

function listen(socket, receive) {
  let buffer = ''
  socket.setEncoding('utf8')
  socket.on('data', chunk => {
    buffer += chunk
    while (buffer.includes('\n')) {
      const at = buffer.indexOf('\n')
      const line = buffer.slice(0, at)
      buffer = buffer.slice(at + 1)
      try { receive(JSON.parse(line)) } catch { return socket.destroy() }
    }
    if (buffer.length > 48 * 1024 * 1024) socket.destroy()
  })
  socket.on('error', () => socket.destroy())
}
function send(socket, value) {
  if (socket?.writable) socket.write(JSON.stringify(value) + '\n')
}
function serve(file, fixture) {
  delete process.env.ELECTRON_RUN_AS_NODE
  require('./transport.cjs').avoidManagedOOM('flowmux-chat-host-')
  const dir = fs.mkdtempSync('/tmp/flowmux-chat-')
  const endpoint = path.join(dir, 'host')
  const secret = randomUUID()
  let client, options = {}, idle
  const active = new Map()
  function expire() {
    clearTimeout(idle)
    idle = setTimeout(shutdown, active.size ? 30 * 60 * 1000 : 15000)
  }
  function shutdown() {
    runtime.prune(new Set())
    server.close()
    // Its close event must not start another idle timer.
    const socket = client
    client = null
    socket?.destroy()
    try {
      if (JSON.parse(fs.readFileSync(file)).secret === secret) fs.unlinkSync(file)
    } catch {}
    fs.rmSync(dir, { recursive: true, force: true })
    clearTimeout(idle)
  }
  function post(event) {
    const turn = active.get(event.chat)
    if (turn) {
      if (event.status && event.status !== 'working') turn.finished = true
      if (event.steerKey !== undefined) turn.steerKey = event.steerKey
      if (event.sessionId) turn.session = event.sessionId
      if (event.text) { turn.messages.push({ body: event.text }); turn.partial = '' }
      if (event.delta) turn.partial += event.delta
      if (event.approval !== undefined) turn.approval = event.approval
      if (event.usage) turn.usage = event.usage
      if (event.context) turn.context = event.context
      if (event.work) require('./transcript-work.cjs').updateWork(turn, event.work)
      if (!client && (event.turn || event.outcome || turn.finished)) turn.pending.push(event)
    }
    send(client, { event })
    if (client && turn?.finished) active.delete(event.chat)
  }
  // Both requested and automatic turns start here, including while the UI is away.
  function begin(key, agent, cwd, session, prompt) {
    const previous = active.get(key)
    active.set(key, { agent, cwd, session, messages: [prompt], started: Date.now(), partial: '',
      pending: [], previous: previous?.finished ? previous : undefined })
    if (!client) expire()
  }
  const profile = path.dirname(file)
  const runtime = require('./chat.cjs').chat(post, agentLauncher(profile, fixture),
    () => client ? options : {}, profile, begin)
  async function dispatch(socket, { method, args, id, preferences }) {
    try {
      if (socket !== client) return
      options = preferences || {}
      if (method === 'close') return shutdown()
      if (method === 'restore') {
        const tabs = new Map(args)
        for (const [key, turn] of active) {
          const tab = tabs.get(key)
          if (tab?.agent !== turn.agent || tab.cwd !== turn.cwd) {
            active.delete(key)
            continue
          }
          const turns = []
          for (let t = turn; t; t = t.previous) turns.push(t)
          for (const t of turns.reverse()) {
            send(socket, { event: { chat: key, reattached: {
              prompt: t.messages[0], answers: t.messages.slice(1), started: t.started,
              partial: t.partial, sessionId: t.session,
            }, name: t.agent, status: 'working', approval: t.approval || null, steerKey: t.steerKey,
              usage: t.usage, context: t.context } })
            for (const event of t.pending) send(socket, { event })
          }
          delete turn.previous
          if (turn.finished) active.delete(key)
        }
        runtime.prune(active)
      } else {
        if (!['start','stop','answer','stopTask','steer','detach','prune','refreshPermissions','matches'].includes(method))
          throw Error('Unknown chat action')
        if (method === 'start' && runtime.busy(args[0])) throw Error('Already working')
        if (method === 'prune') {
          args = [new Set(args)]
          for (const key of active.keys()) if (!args[0].has(key)) active.delete(key)
        }
        const result = await runtime[method](...args)
        if (method === 'steer' && result?.status === 'accepted' && active.has(args[0]))
          active.get(args[0]).messages.push({ own: true, steered: true, body: args[2].prompt, files: args[2].imageIds })
        send(socket, { id, result })
        return
      }
      send(socket, { id })
    } catch (e) {
      if (method === 'start' && !runtime.busy(args[0])) active.delete(args[0])
      send(socket, { id, error: e.message })
    }
  }
  function admit(socket) {
    if (client || !server.listening) return socket.destroy()
    if (socket.destroyed) return
    socket.setTimeout(0)
    clearTimeout(idle)
    client = socket
    send(socket, { ready: true })
  }
  const server = net.createServer(socket => {
    socket.setTimeout(5000, () => socket.destroy())
    listen(socket, message => {
      if (client === socket) return dispatch(socket, message)
      if (message.secret !== secret) return socket.destroy()
      // A reopened app can connect before the previous connection has closed.
      // Wait for it. A client that stays connected leaves this one to time out.
      if (client) return client.once('close', () => admit(socket))
      admit(socket)
    })
    socket.once('close', () => {
      if (client !== socket) return
      client = null
      options = {}
      expire()
    })
  })
  server.listen(endpoint, () => {
    require('./profile.cjs').save(file, { endpoint, secret })
    process.stdout.write('ready\n')
    expire()
  })
}
if (require.main === module) serve(process.argv[2], process.argv[3] === 'test')

function chatHost(dir, post, preferences, fixture) {
  const file = path.join(dir, 'chat-host.json')
  const busy = new Set(), requests = new Map()
  let socket, opening, closed = false
  async function open(create) {
    if (socket?.writable) return
    if (opening) return opening
    opening = (async () => {
      let descriptor = require('./profile.cjs').read(file)
      if (descriptor.endpoint) {
        const { endpoint, secret } = descriptor
        if (!/^\/tmp\/flowmux-chat-[A-Za-z0-9]+\/host$/.test(endpoint) || !secret)
          throw Error('Invalid chat host descriptor')
        try {
          const owner = fs.lstatSync(path.dirname(endpoint))
          if (!owner.isDirectory() || owner.uid !== process.getuid() || (owner.mode & 0o077))
            throw Error('Invalid chat host directory')
          return await connect(descriptor)
        } catch (e) {
          if (!['ENOENT', 'ECONNREFUSED'].includes(e.code)) throw e
        }
      }
      if (!create) return
      const child = scopedSpawn(dir, 'host', process.execPath, [__filename, file, fixture ? 'test' : 'live'], {
        detached: true, stdio: ['ignore', 'pipe', 'ignore'],
        env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' },
      })
      child.unref()
      await new Promise((resolve, reject) => {
        child.once('error', reject)
        child.stdout.once('data', resolve)
        child.stdout.once('end', () => reject(Error('Chat host failed to start')))
      })
      child.stdout.destroy()
      await connect(require('./profile.cjs').read(file))
    })()
    try { await opening } finally { opening = null }
  }
  async function connect({ endpoint, secret }) {
    const channel = net.connect(endpoint)
    await once(channel, 'connect')
    const ready = new Promise((resolve, reject) => {
      channel.setTimeout(5000, () => channel.destroy())
      channel.once('close', () => {
        reject(Error('Chat host unavailable'))
        if (socket !== channel) return
        socket = null
        for (const req of requests.values()) req.reject(Error('Chat connection lost'))
        requests.clear()
        if (!closed) for (const chat of busy) post({ chat, disconnected: true, status: 'blocked', error: 'Chat host disconnected' })
        busy.clear()
      })
      listen(channel, ({ ready, event, id, result, error }) => {
        if (ready) {
          channel.setTimeout(0)
          socket = channel
          return resolve()
        }
        if (event) {
          if (event.chat && event.status) {
            if (event.status === 'working') busy.add(event.chat)
            else busy.delete(event.chat)
          }
          post(event)
          return
        }
        const req = requests.get(id)
        requests.delete(id)
        if (error) req?.reject(Error(error))
        else req?.resolve(result)
      })
    })
    send(channel, { secret })
    return ready
  }
  async function call(method, args) {
    await open(method === 'start')
    if (!socket || closed) {
      if (['restore','prune','refreshPermissions','detach','stop'].includes(method)) return
      throw Error('Chat connection is offline')
    }
    const id = randomUUID()
    const { chat_auto_allow, chat_auto_allow_agents } = preferences()
    return new Promise((resolve, reject) => {
      requests.set(id, { resolve, reject })
      send(socket, { method, args, id, preferences: { chat_auto_allow, chat_auto_allow_agents } })
    })
  }
  return {
    busy: id => busy.has(id),
    restore: tabs => call('restore', [...tabs].filter(([, t]) => t.kind.type === 'chat').map(([id,t]) => [id,t.kind])),
    start: (...args) => call('start', args),
    matches: (...args) => call('matches', args),
    steer: (...args) => call('steer', args),
    answer: (...args) => call('answer', args),
    stopTask: (...args) => call('stopTask', args),
    stop: (...args) => call('stop', args),
    detach: (...args) => call('detach', args),
    refreshPermissions: () => { if (socket) call('refreshPermissions', []).catch(() => {}) },
    prune: tabs => {
      if (socket || opening) call('prune', [...tabs.keys()]).catch(() => {})
    },
    close(crashed) {
      closed = true
      if (!crashed) send(socket, { method: 'close' })
      socket?.end()
    },
  }
}
module.exports = { chatHost, agentLauncher }
