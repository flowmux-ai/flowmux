// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { updates, version } = require('../updates.cjs')

function client(t, ...responses) {
  const state = { calls: 0, events: [], opened: [] }
  const manager = updates({
    running: '0.9.10',
    settings: {
      ignoredRelease(value) {
        if (value) state.skip = value
        return state.skip
      },
    },
    async fetch(url, opts) {
      state.calls++
      assert.equal(url, 'https://api.github.com/repos/flowmux-ai/flowmux/releases/latest')
      assert.equal(opts.credentials, 'omit')
      assert.equal(opts.redirect, 'error')
      const next = responses.shift()
      if (next instanceof Error) throw next
      return { ok: true, json: async () => (typeof next === 'string' ? { tag_name: next } : next) }
    },
    notify(event) {
      state.events.push(event)
    },
    open(url) {
      state.opened.push(url)
    },
  })
  t.after(() => manager.stop())
  return { state, manager, last: () => state.events.at(-1) }
}

test('accepts only three release numbers in the native u64 range', () => {
  assert.equal(version('v0.10.1'), '0.10.1')
  assert.equal(version('001.2.18446744073709551615'), '1.2.18446744073709551615')
  for (const tag of [
    null,
    {},
    '0.1',
    '1.2.3.4',
    '1.2.3-rc.1',
    '1.2.3?x',
    'v1.2.3/../',
    'v1.2.3\n',
    '1.2.18446744073709551616',
  ])
    assert.equal(version(tag), null)
})

test('starts one daily check, shares pending checks and stops on close', async (t) => {
  let tick
  const realInterval = global.setInterval
  t.mock.method(global, 'setInterval', (fn, ms) => {
    assert.equal(ms, 86400000)
    tick = fn
    return realInterval(fn, ms)
  })
  const { state, manager, last } = client(t, 'v0.9.10', 'v0.10.0')
  manager.start()
  manager.start()
  assert.ok(last().checking)
  await manager.check()
  assert.equal(state.calls, 1)
  assert.equal(last().available, null)
  assert.equal(last().checked, true)
  tick()
  await manager.check()
  assert.equal(last().available, '0.10.0')
  assert.ok(last().show)
  manager.stop()
  tick()
  assert.equal(state.calls, 2)
})

test('failed, draft and malformed responses do not replace a valid release', async (t) => {
  const { manager, last, state } = client(
    t,
    '0.10.1',
    new Error('offline'),
    { tag_name: 'v1.0.0', draft: true },
    { tag_name: 'v1.0.0', prerelease: true },
    'bad',
  )
  await manager.check()
  for (let i = 0; i < 4; i++) {
    await assert.rejects(manager.check(), /offline|Invalid/)
    assert.equal(last().available, '0.10.1')
    assert.ok(!last().checking)
  }
  assert.throws(() => manager.act('open', 'https://example.com/'), /changed/)
  manager.act('open', '0.10.1')
  assert.deepEqual(state.opened, ['https://github.com/flowmux-ai/flowmux/releases/tag/0.10.1'])
})

test('skip suppresses the same or older releases and stale clicks never override a newer release', async (t) => {
  const { manager, last, state } = client(t, 'v0.12.0', 'v0.12.0', 'v0.11.0', 'v0.13.0', '0.8.4')
  await manager.check()
  manager.act('ignore', '0.12.0')
  assert.equal(state.skip, '0.12.0')
  for (let i = 0; i < 2; i++) {
    await manager.check()
    assert.equal(last().show, false)
  }
  const pending = manager.check()
  assert.throws(() => manager.act('open', '0.11.0'), /changed/)
  await pending
  assert.equal(last().show, true)
  assert.throws(() => manager.act('ignore', '0.12.0'), /changed/)
  await manager.check()
  assert.equal(last().available, null)
  assert.throws(() => manager.act('open', '0.8.4'), /changed/)
  assert.deepEqual(state.opened, [])
})

test('Source builds require confirmation and publish progress from the original checkout',
  { skip: process.platform === 'win32' }, async t => {
    const fs = require('node:fs')
    const path = require('node:path')
    const dir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'fm-source-'))
    t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
    fs.writeFileSync(path.join(dir, 'install.sh'), 'echo "==> compiling"\ntouch built\n')
    let allow = false
    const events = []
    const manager = updates({ running: '1.0.0', sourceRoot: dir, confirmBuild: async () => allow,
      settings: { ignoredRelease() {} }, notify: state => events.push(state) })
    await manager.act('rebuild')
    assert.equal(fs.existsSync(path.join(dir, 'built')), false)
    allow = true
    await manager.act('rebuild')
    assert.equal(fs.existsSync(path.join(dir, 'built')), true)
    assert.ok(events.some(s => s.building && s.progress === 'compiling'))
    assert.match(events.at(-1).progress, /restart/)
  })
