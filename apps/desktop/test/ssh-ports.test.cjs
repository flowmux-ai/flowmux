// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const path = require('node:path')
const os = require('node:os')
const { once, EventEmitter } = require('node:events')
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
  assert.deepEqual(await restored, ['one', spec.id, 'https://127.0.0.1:' + local + '/'])
  jobs[0].ended()
  assert.equal(next.resolve('one', spec.id), 'https://127.0.0.1:' + local + '/')
  next.update({ spaces: [] })
  assert.ok(jobs[1].stopped)
  assert.deepEqual(retired, [spec.id, spec.id])
  assert.deepEqual(await next.request('one', { action: 'list' }), [])
  next.close()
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
