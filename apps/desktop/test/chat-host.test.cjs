// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { execFileSync } = require('node:child_process')
const { setTimeout: delay } = require('node:timers/promises')
const { chatHost, agentLauncher } = require('../chat-host.cjs')

test('Chat launches preserve literal arguments and use the configured fallback when disabled', {
  skip: process.platform !== 'linux', timeout: 10000,
}, async t => {
  const cwd = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-chat-scope-'))
  t.after(() => fs.rmSync(cwd, { recursive: true, force: true }))
  const launch = agentLauncher(cwd, false)
  const prompt = 'literal $HOME ${USER} $$ with spaces'
  for (const isolation of ['auto', 'off']) {
    fs.writeFileSync(path.join(cwd, 'options.json'), JSON.stringify({
      process_isolation: isolation, child_oom_score_adj: 423,
    }))
    const child = launch('/bin/sh', ['-c', 'echo "$1"; cat /proc/self/oom_score_adj /proc/self/cgroup', 'sh', prompt],
      { cwd, env: process.env })
    const output = await require('node:stream/consumers').text(child.stdout)
    const [argument, score, group] = output.trimEnd().split('\n')
    assert.equal(argument, prompt)
    if (isolation === 'off') {
      assert.equal(score, '423')
      assert.equal(group, fs.readFileSync('/proc/self/cgroup', 'utf8').split('\n')[0])
    }
  }
})

test('A killed provider releases its scoped children without reporting a memory failure', {
  skip: process.platform !== 'linux', timeout: 5000,
}, async t => {
  const cwd = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-chat-exit-'))
  t.after(() => fs.rmSync(cwd, { recursive: true, force: true }))
  const child = agentLauncher(cwd, false)('/bin/sh', ['-c', `
    grep -q '/flowmux-chat-' /proc/self/cgroup || exit 77
    sleep 8 &
    echo "$!"
    kill -KILL $$
  `], { cwd, env: process.env })
  const closed = require('node:events').once(child, 'close')
  const pid = (await require('node:stream/consumers').text(child.stdout)).trim()
  const [code, signal] = await closed
  if (code === 77) return t.skip('No systemd user scope')
  assert.equal(signal, 'SIGKILL')
  assert.equal(await child.oomKilled, false)
  assert.match(pid, /^\d+$/)
  for (let i = 0; i < 30 && fs.existsSync('/proc/' + pid); i++) await delay(50)
  assert.equal(fs.existsSync('/proc/' + pid), false)
})

test('Reconnect keeps a pending automatic Codex goal turn', {
  skip: process.platform === 'win32', timeout: 15000,
}, async (t) => {
  const cwd = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-goal-'))
  const ready = Promise.withResolvers()
  let host = chatHost(cwd, e => {
    if (e.approval) ready.resolve(e.approval)
    if (e.error) ready.reject(Error(e.error))
  }, () => ({}), true)
  t.after(() => {
    host.close(false)
    fs.rmSync(cwd, { recursive: true, force: true })
  })
  await host.start('tab', 'codex', cwd, '/goal Reconnect', null, {})
  const approval = await ready.promise
  // A reopened app can connect before the host sees the previous one close.
  const previous = host
  const events = []
  host = chatHost(cwd, e => events.push(e), () => ({}), true)
  const restoring = host.restore([['tab', { kind: { type: 'chat', agent: 'codex', cwd } }]])
  await delay(200)
  assert.deepEqual(events, [])
  previous.close(true)
  await restoring
  assert.equal(host.busy('tab'), true)
  const restored = events.find(e => e.reattached)
  assert.equal(restored.reattached.sessionId, 'test-session')
  assert.equal(restored.reattached.prompt.automatic, true)
  assert.match(restored.reattached.prompt.body, /Reconnect/)
  assert.equal(restored.reattached.prompt.work[0].id, 'scan')
  assert.equal(restored.reattached.prompt.work[0].running, true)
  assert.deepEqual(restored.approval, approval)
  assert.deepEqual(restored.context, { used: 150, window: 1000 })
  await host.stop('tab')
  host.close(false)
  const running = () => execFileSync('ps', ['-axww', '-o', 'args='], { encoding: 'utf8' }).includes(cwd)
  for (let i = 0; i < 50 && running(); i++) await delay(100)
  assert.equal(running(), false, 'The closed host is still running')
})
