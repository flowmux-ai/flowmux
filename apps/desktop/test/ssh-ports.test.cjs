// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const path = require('node:path')
const os = require('node:os')
const { once, EventEmitter } = require('node:events')
const { setTimeout: delay } = require('node:timers/promises')
const { sshHistory } = require('../ssh-history.cjs')
const { ports } = require('../ssh-ports.cjs')
const { savedBrowserUrl } = require('../profile.cjs')
const root = { kind: 'leaf', content: { surfaces: [{ id: 'a' }, { id: 'b' }] } }
const ssh = { host: 'test', cwd: '/home/team', tmux: true, identity_file: 'user key' }
const layout = {
  spaces: [{ id: 'one', ssh, name: 'Project', root }],
  pids: { a: 1 },
  ssh_ready: ['a'],
}
const offline = { ...layout, ssh_ready: [] }
test('History ignores failed logins, daemon attachment and later splits. Writes precede reads.', async () => {
  const log = []
  const history = sshHistory('profile', async (profile, value) => {
    assert.equal(profile, 'profile')
    if (value) {
      await require('node:timers/promises').setTimeout(20)
      log.push(value)
    }
    return log.at(-1)
  })
  history.update(null, layout)
  history.update(offline, offline)
  assert.equal(await history.read(), undefined)
  history.update(offline, layout)
  history.update(layout, { ...layout, ssh_ready: ['a', 'b'] })
  history.update(layout, offline)
  assert.deepEqual(await history.read(), { name: 'Project', ssh })
  assert.equal(log.length, 1)
})
test('A locked keyring warns without storing a plaintext fallback or blocking later reads', async () => {
  const alerts = []
  const history = sshHistory(
    'profile',
    async (_, saved) => {
      if (saved) throw Error('locked')
      return null
    },
    (message) => alerts.push(message),
  )
  history.update(offline, layout)
  assert.equal(await history.read(), null)
  assert.match(alerts[0], /not remembered/)
})
async function fixture(t) {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'fm-ports-'))
  t.after(() => fs.rm(dir, { recursive: true, force: true }))
  return dir
}
test('Fixed HTTPS binding survives relaunch without starting a disconnected SSH workspace', async (t) => {
  const dir = await fixture(t)
  const jobs = [],
    retired = []
  const signal = new EventEmitter()
  const factory = () =>
    ports(
      dir,
      (id) => retired.push(id),
      assert.fail,
      (w, id, url) => signal.emit('restored', w, id, url),
      (target, spec, port, ended) => {
        assert.equal(target, ssh)
        assert.equal(port, local)
        const job = {
          ready: Promise.resolve(),
          stop() {
            this.stopped = true
          },
          ended,
        }
        jobs.push(job)
        return job
      },
    )
  const server = require('node:net').createServer().listen(0, '127.0.0.1')
  await once(server, 'listening')
  const local = server.address().port
  await new Promise((resolve) => server.close(resolve))
  const first = factory()
  const q = { action: 'add', https: true, remote_port: 443, local_port: local }
  first.update(offline)
  await assert.rejects(first.request('one', q), /not connected/)
  first.update(layout)
  for (const remote_port of [0, -1, 1.5, '80', 65536])
    await assert.rejects(first.request('one', { ...q, remote_port }), /remote port/)
  const [spec] = await first.request('one', q)
  const binding = 'flowmux-ssh-preview://' + spec.id + '/'
  assert.equal(savedBrowserUrl(binding), binding)
  assert.equal(savedBrowserUrl(binding + '?secret=1'), 'about:blank')
  assert.throws(() => first.resolve('two', spec.id), /not active/)
  first.close()
  assert.ok(jobs[0].stopped)
  const next = factory()
  next.update(offline)
  assert.equal(jobs.length, 1)
  assert.equal((await next.request('one', { action: 'list' }))[0].local_port, null)
  const restored = once(signal, 'restored')
  next.update(layout)
  assert.deepEqual(await restored, ['one', spec.id, 'https://127.0.0.1:' + local])
  jobs[0].ended()
  assert.equal(next.resolve('one', spec.id), 'https://127.0.0.1:' + local)
  next.update({ spaces: [] })
  assert.ok(jobs[1].stopped)
  assert.deepEqual(retired, [spec.id, spec.id])
  assert.deepEqual(await next.request('one', { action: 'list' }), [])
  next.close()
})
test('A CLI forward keeps its ID, a repeated request reuses it and restarts it once stopped', async (t) => {
  const dir = await fixture(t)
  const jobs = [],
    alerts = []
  const f = ports(
    dir,
    () => {},
    (message) => alerts.push(message),
    undefined,
    (target, spec, port, ended) => {
      const job = { ready: Promise.resolve(), stop() {}, ended }
      jobs.push(job)
      return job
    },
  )
  f.update(layout)
  const id = require('node:crypto').randomUUID()
  const q = { action: 'add', id, remote_port: 3000, https: false }
  const [spec] = await f.request('one', q)
  assert.equal(spec.id, id)
  assert.deepEqual(await f.request('one', q), [spec])
  assert.equal(jobs.length, 1)
  await assert.rejects(f.request('one', { ...q, remote_port: 3001 }), /different mapping/)
  await assert.rejects(f.request('one', { ...q, local_port: 4000 }), /different mapping/)
  await assert.rejects(f.request('one', { ...q, id: '../x' }), /Invalid forward ID/)
  jobs[0].ended()
  assert.match(alerts[0], /stopped/)
  assert.equal((await f.request('one', { action: 'list' }))[0].local_port, null)
  const [again] = await f.request('one', q)
  assert.equal(jobs.length, 2)
  assert.equal(again.id, id)
  assert.notEqual(again.local_port, null)
  f.update(offline)
  await assert.rejects(f.request('one', q), /SSH is not connected/)
  f.close()
})
test('Another workspace cannot reuse a live or disconnected forward ID', async (t) => {
  const dir = await fixture(t)
  const jobs = []
  const f = ports(
    dir,
    () => {},
    assert.fail,
    undefined,
    () => {
      const job = {
        ready: Promise.resolve(),
        stop() {
          this.stopped = true
        },
      }
      jobs.push(job)
      return job
    },
  )
  const two = { id: 'two', ssh, root: { kind: 'leaf', content: { surfaces: [{ id: 'c' }] } } }
  const spaces = [...layout.spaces, two]
  f.update({ spaces, ssh_ready: ['a', 'c'] })
  const id = require('node:crypto').randomUUID()
  const q = { action: 'add', id, remote_port: 3000, https: false }
  const [first] = await f.request('one', q)
  await assert.rejects(f.request('two', { ...q, remote_port: 3001 }), /another workspace/)
  await assert.rejects(f.request('two', q), /another workspace/)
  assert.deepEqual(await f.request('two', { action: 'list' }), [])
  await assert.rejects(f.request('two', { action: 'remove', id }), /not found/)
  assert.equal(f.resolve('one', id), 'http://127.0.0.1:' + first.local_port)
  assert.equal(jobs.length, 1)
  assert.ok(!jobs[0].stopped)
  f.update({ spaces, ssh_ready: ['c'] })
  assert.ok(jobs[0].stopped)
  await assert.rejects(f.request('two', q), /another workspace/)
  await f.request('one', { action: 'remove', id })
  assert.equal((await f.request('two', q))[0].id, id)
  assert.equal(jobs.length, 2)
  f.close()
})
test('A disconnected launch cannot publish or persist a late response', async (t) => {
  const dir = await fixture(t)
  let ready,
    stopped = false
  const signal = new EventEmitter()
  const f = ports(
    dir,
    () => {},
    assert.fail,
    undefined,
    () => {
      const promise = new Promise((resolve) => {
        ready = resolve
      })
      signal.emit('launch')
      return {
        ready: promise,
        stop() {
          stopped = true
        },
      }
    },
  )
  f.update(layout)
  const started = once(signal, 'launch')
  const request = f.request('one', { action: 'add', remote_port: 8080, https: false })
  await started
  f.update(offline)
  ready()
  await assert.rejects(request, /changed/)
  assert.ok(stopped)
  assert.deepEqual(await fs.readdir(dir), [])
})

const serverPath = process.env.FLOWMUX_TEST_SSHD || '/usr/sbin/sshd'
test(
  'A port forward reuses the SSH tab login after new logins stop working',
  {
    skip: process.platform === 'win32' || !require('node:fs').existsSync(serverPath),
  },
  async (t) => {
    assert.match(serverPath, /^\/[\w./-]+$/)
    const { execFileSync, spawn } = require('node:child_process')
    const { randomUUID } = require('node:crypto')
    const net = require('node:net')
    const http = require('node:http')
    const { start } = require('../ssh-ports.cjs')
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-mux-'))
    const free = async () => {
      const server = net.createServer().listen(0, '127.0.0.1')
      await once(server, 'listening')
      const { port } = server.address()
      server.close()
      return port
    }
    const reachable = (port) =>
      new Promise((resolve) => {
        const socket = net.connect(port, '127.0.0.1', () => resolve(!!socket.destroy()))
        socket.on('error', () => resolve(false))
      })
    const file = (name) => path.join(dir, name)
    for (const name of ['host', 'client'])
      execFileSync('ssh-keygen', ['-q', '-t', 'ed25519', '-N', '', '-f', file(name)])
    await fs.copyFile(file('client.pub'), file('keys'))
    // macOS sshd cannot start an audit session in inetd mode without root, and
    // Linux sshd needs its root-owned runtime directory to listen.
    const listen = process.platform === 'darwin' ? await free() : null
    await fs.writeFile(
      file('server'),
      [
        ...(listen ? ['Port ' + listen, 'ListenAddress 127.0.0.1'] : []),
        'HostKey ' + file('host'),
        'AuthorizedKeysFile ' + file('keys'),
        'AuthenticationMethods publickey',
        'UsePAM no',
        'StrictModes no',
        '',
      ].join('\n'),
    )
    const host = (await fs.readFile(file('host.pub'), 'utf8')).split(' ').slice(0, 2).join(' ')
    await fs.writeFile(
      file('known'),
      (listen ? '[127.0.0.1]:' + listen : 'shared') + ' ' + host + '\n',
    )
    await fs.writeFile(
      file('config'),
      [
        'Host shared',
        '  User ' + os.userInfo().username,
        '  IdentityFile ' + file('client'),
        '  IdentitiesOnly yes',
        '  IdentityAgent none',
        '  UserKnownHostsFile ' + file('known'),
        '  GlobalKnownHostsFile /dev/null',
        ...(listen
          ? ['  HostName 127.0.0.1', '  Port ' + listen]
          : ['  ProxyCommand ' + serverPath + " -i -e -f '" + file('server') + "'"]),
        '',
      ].join('\n'),
    )
    const sshd =
      listen && spawn(serverPath, ['-D', '-e', '-f', file('server')], { stdio: 'ignore' })
    const page = http.createServer((_, res) => res.end('shared')).listen(0, '127.0.0.1')
    await once(page, 'listening')
    t.after(async () => {
      if (sshd) sshd.kill()
      page.close()
      await fs.rm(dir, { recursive: true, force: true })
    })
    for (let i = 0; listen && i < 50 && !(await reachable(listen)); i++) await delay(100)
    // The host creates this private directory for SSH tabs.
    const control = '/tmp/flowmux-ssh-' + process.getuid()
    await fs.mkdir(control, { mode: 0o700 }).catch(() => {})
    const workspace = randomUUID()
    const socket = path.join(control, workspace.slice(0, 13))
    // A tab logs in as the master, then its own session ends.
    const ssh = ['-F', file('config'), '-o', 'BatchMode=yes', '-o', 'StrictHostKeyChecking=yes']
    execFileSync('/usr/bin/ssh', [
      ...ssh,
      ...['-o', 'ControlMaster=auto', '-o', 'ControlPath=' + socket, '-o', 'ControlPersist=60'],
      'shared',
      'true',
    ])
    t.after(() =>
      execFileSync('/usr/bin/ssh', ['-S', socket, '-O', 'exit', 'x'], { stdio: 'ignore' }),
    )
    await fs.writeFile(file('keys'), '')
    assert.throws(() =>
      execFileSync('/usr/bin/ssh', [...ssh, 'shared', 'true'], { stdio: 'ignore' }),
    )
    const target = { host: 'shared', config_file: file('config') }
    const spec = { remote_port: page.address().port }
    const local = await free()
    const job = start(target, spec, local, () => {}, workspace)
    await job.ready
    const body = await new Promise((resolve, reject) =>
      http
        .get('http://127.0.0.1:' + local, (res) => res.on('data', (d) => resolve(String(d))))
        .on('error', reject),
    )
    assert.equal(body, 'shared')
    job.stop()
    for (let i = 0; i < 50 && (await reachable(local)); i++) await delay(100)
    assert.equal(await reachable(local), false)
    // Another workspace never borrows this login.
    const other = start(target, spec, await free(), () => {}, randomUUID())
    await assert.rejects(other.ready)
  },
)
