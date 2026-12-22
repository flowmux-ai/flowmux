// SPDX-License-Identifier: GPL-3.0-or-later
require('./fixture-path.cjs')
const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { spawn } = require('node:child_process')
const { chat } = require('../chat.cjs')
const fixture = require.resolve('./acp-fixture.cjs')

function harness(options = {}) {
  const posts = []
  const waiters = []
  const post = (m) => {
    posts.push(m)
    for (const w of [...waiters])
      if (w.match(m)) waiters.splice(waiters.indexOf(w), 1) && w.resolve(m)
  }
  const programs = []
  const children = []
  const c = chat(
    post,
    (program, args, opts) => {
      programs.push([program, ...args])
      const child = spawn(process.execPath, [fixture, ...args], { cwd: opts.cwd, stdio: 'pipe' })
      children.push(child)
      return child
    },
    () => options,
  )
  const next = (match) =>
    new Promise((resolve, reject) => {
      waiters.push({ match, resolve })
      setTimeout(
        () => reject(Error('timeout after ' + JSON.stringify(posts.slice(-4)).slice(0, 800))),
        5000,
      ).unref()
    })
  const done = (id) => next((m) => m.chat === id && ['done', 'blocked', 'idle'].includes(m.status))
  return { c, posts, next, done, programs, children }
}

test('ACP plans identify the active step separately from pending and completed steps', async (t) => {
  const { c, posts, done } = harness()
  t.after(() => c.prune(new Set()))
  const end = done('steps')
  c.start('steps', 'gemini', process.cwd(), 'revised plan')
  await end
  assert.deepEqual(posts.filter(m => m.work?.kind === 'plan').map(m => m.work.detail),
    ['· Read files', '→ Read files', '✓ Read files'])
})

for (const input of ['oversized permission', 'fallback permission', 'empty permission']) {
  for (const automatic of [false, true]) {
    test(`ACP live fixture ${input}, auto-allow ${automatic}`, { timeout: 10000 }, async (t) => {
      const { c, posts, next, done } = harness({
        chat_auto_allow: automatic,
        chat_auto_allow_agents: ['Gemini'],
      })
      t.after(() => c.prune(new Set()))
      const end = done('large')
      const manual = !automatic || input === 'empty permission'
      const asked = manual && next((m) => m.approval)
      c.start('large', 'gemini', process.cwd(), input)
      if (manual) {
        const { approval } = await asked
        if (input === 'empty permission') {
          assert.deepEqual(approval.labels, ['Deny'])
          c.answer('large', approval.key, 'Deny')
        } else {
          assert.deepEqual(approval.labels, ['Allow once', 'Deny'])
          assert.ok(approval.detail.endsWith('\n… (truncated)'))
          assert.equal(approval.detail.length, 32768 + '\n… (truncated)'.length)
          c.answer('large', approval.key, 'Allow once')
          assert.throws(() => c.answer('large', approval.key, 'Allow once'))
        }
      }
      assert.equal((await end).status, 'done')
      assert.equal(
        posts.findLast((m) => m.turn).turn.answer,
        input === 'empty permission' ? 'Denied' : 'Allowed',
      )
      assert.equal(
        posts.filter((m) => m.activity?.includes('Automatically allowed once')).length,
        manual ? 0 : 1,
      )
      const { receipt } = posts.find((m) => m.receipt)
      assert.equal(receipt.title, 'Agent permission request')
      assert.match(receipt.detail, input === 'empty permission' ? /^Write file$/ : /^Write file\n[^]*a\.txt/)
      assert.ok(posts.findLast((m) => m.turn).turn.receipts.every((r) => !('detail' in r)))
    })
  }
}

test('ACP punctuation stays confined to JSON session IDs', () => {
  const { validSession } = require('../acp.cjs')
  for (const provider of ['agy', 'gemini', 'opencode']) {
    assert.ok(validSession(provider, 'acp.session:1'))
    for (const id of ['a'.repeat(129), '', 'x/y', 'id\n', 'id test', '__proto__', {}, null])
      assert.equal(validSession(provider, id), false)
  }
  assert.ok(validSession('cline', 'acp.session:1', true))
  for (const provider of ['claude', 'codex', 'cline'])
    assert.equal(validSession(provider, 'acp.session:1'), false)
})

test('ACP opaque session IDs survive continuation and loading in a new process', async (t) => {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'acp-opaque-'))
  const { c, posts, done, children } = harness()
  t.after(async () => {
    // Windows keeps the working directory locked until both agents exit.
    const exits = children
      .filter((child) => child.exitCode === null && child.signalCode === null)
      .map((child) => require('node:events').once(child, 'exit'))
    c.prune(new Set())
    await Promise.all(exits)
    await fs.promises.rm(cwd, { recursive: true, force: true, maxRetries: 5 })
  })
  c.start('a', 'gemini', cwd, 'hi')
  assert.equal((await done('a')).status, 'done')
  const id = posts.find((m) => m.turn).sessionId
  assert.equal(id, 'acp.session:1')
  for (const tab of ['a', 'b']) {
    c.start(tab, 'gemini', cwd, 'again', id)
    assert.equal((await done(tab)).status, 'done')
    assert.equal(posts.findLast((m) => m.chat === tab && m.turn).sessionId, id)
  }
})

test('ACP chats run, keep one agent process, ask permission, stop and resume', async (t) => {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'acp-'))
  const { c, posts, next, done, programs } = harness()
  t.after(() => c.prune(new Set()))
  c.start('a', 'gemini', cwd, 'hi', undefined, { acpArgs: ['--experimental-acp'] })
  let end = await done('a')
  assert.equal(end.status, 'done')
  const first = posts.find((m) => m.chat === 'a' && m.turn)
  assert.match(first.turn.answer, /^Hello ACP m1 \d+$/)
  assert.equal(first.sessionId, 'acp-session-1')
  assert.deepEqual(programs[0], ['gemini', '--experimental-acp'])
  assert.ok(posts.some((m) => m.context?.used === 50))
  assert.deepEqual(first.stats.usage, { input_tokens: 111, output_tokens: 22 })
  assert.equal(posts.filter((m) => m.usage).length, 1)
  assert.deepEqual(posts.findLast((m) => m.chat === 'a' && m.commands).commands, [
    { name: 'review', description: 'review changes', hint: '[commit]', skill: false },
  ])
  // The same process continues the conversation and applies the model.
  c.start('a', 'gemini', cwd, 'again', 'acp-session-1', { model: 'm2' })
  await done('a')
  const second = posts.filter((m) => m.chat === 'a' && m.turn).at(-1)
  assert.equal(second.turn.answer.split(' ').at(-1), first.turn.answer.split(' ').at(-1))
  assert.match(second.turn.answer, / m2 /)
  assert.equal(second.stats.usage, undefined)
  assert.equal(programs.length, 1)
  // Permission: only allow_once and reject options are offered.
  const asked = next((m) => m.chat === 'a' && m.approval)
  c.start('a', 'gemini', cwd, 'permission', 'acp-session-1')
  const { approval } = await asked
  assert.deepEqual(approval.labels, ['Allow once', 'Deny'])
  assert.match(approval.detail, /a\.txt/)
  c.answer('a', approval.key, 'Allow once')
  await done('a')
  assert.equal(posts.filter((m) => m.chat === 'a' && m.turn).at(-1).turn.answer, 'Allowed')
  assert.ok(
    posts.some((m) => m.work?.id === 'c1' && m.work.kind === 'file change' && !m.work.running),
  )
  // Stop cancels the running prompt.
  const working = next((m) => m.chat === 'a' && m.status === 'working')
  c.start('a', 'gemini', cwd, 'slow', 'acp-session-1')
  await working
  // Let the prompt reach the agent so stop cancels it there.
  await new Promise((resolve) => setTimeout(resolve, 150))
  c.stop('a')
  end = await done('a')
  assert.equal(end.activity, 'Stopped')
  // A new process loads the saved session without replaying it here.
  c.start('b', 'agy', cwd, 'hi', 'acp-session-1')
  await done('b')
  assert.deepEqual(programs.at(-1), ['agy', 'acp'])
  assert.ok(!posts.some((m) => m.chat === 'b' && m.delta === 'old'))
  assert.match(posts.filter((m) => m.chat === 'b' && m.turn).at(-1).turn.answer, /^Hello ACP/)
})

test('ACP chats refuse a mode that skips permission prompts', async (t) => {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'acp-yolo'))
  const { c, done } = harness()
  t.after(() => c.prune(new Set()))
  c.start('y', 'opencode', cwd, 'hi')
  const end = await done('y')
  assert.equal(end.status, 'blocked')
  assert.match(end.error, /skip permission prompts/)
})

test("ACP chats show the agent's own mode and option changes and keep the chosen mode", async (t) => {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'acp-modes'))
  const { c, posts, done } = harness()
  t.after(() => c.prune(new Set()))
  c.start('m', 'gemini', cwd, 'switch', undefined, { access: 'default' })
  assert.equal((await done('m')).status, 'done')
  const { catalog } = posts.findLast((m) => m.chat === 'm' && m.catalog)
  assert.equal(catalog.access.current, 'plan')
  assert.deepEqual(
    catalog.access.choices.map((a) => a.id),
    ['default', 'plan'],
  )
  assert.equal(catalog.models.find((m) => m.default).id, 'm2')
  // The next turn restores the mode the user chose rather than trusting a stale one.
  c.start('m', 'gemini', cwd, 'hi', 'acp-session-1', { access: 'default' })
  assert.equal((await done('m')).status, 'done')
  assert.match(posts.filter((m) => m.chat === 'm' && m.turn).at(-1).turn.answer, / m2 \d+ default$/)
})

test('A chat cannot resume its session while the detached process is still exiting', async (t) => {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'acp-'))
  const { c, done } = harness()
  t.after(() => c.prune(new Set()))
  c.start('d', 'gemini', cwd, 'hi')
  assert.equal((await done('d')).status, 'done')
  const ended = c.detach('d')
  assert.throws(() => c.start('d', 'gemini', cwd, 'hi', 'acp-session-1'), /still ending/)
  await ended
  c.start('d', 'gemini', cwd, 'hi', 'acp-session-1')
  assert.equal((await done('d')).status, 'done')
})

test('Only an agent connection the user did not end reports disconnected', async (t) => {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'acp-'))
  const { c, posts, next, done, children } = harness()
  t.after(() => c.prune(new Set()))
  const lost = (id) => posts.filter((m) => m.chat === id && m.disconnected)
  // Ending, stopping, replacing and pruning are the user's own actions.
  c.start('u', 'gemini', cwd, 'hi')
  await done('u')
  await c.detach('u')
  const working = next((m) => m.chat === 'u' && m.status === 'working')
  c.start('u', 'gemini', cwd, 'slow', 'acp-session-1')
  await working
  await new Promise((resolve) => setTimeout(resolve, 150))
  c.stop('u')
  await done('u')
  c.start('u', 'gemini', cwd, 'hi', 'acp-session-1', { access: 'other' })
  await done('u')
  c.prune(new Set())
  assert.deepEqual(lost('u'), [])
  // An idle agent process that exits on its own is lost.
  c.start('x', 'gemini', cwd, 'hi')
  await done('x')
  const gone = next((m) => m.chat === 'x' && m.disconnected)
  children.at(-1).kill()
  assert.deepEqual(await gone, { chat: 'x', disconnected: true })
  assert.equal(lost('x').length, 1)
})

test('read-only Plan cannot start an ACP turn with inherited elevated access', (t) => {
  const { c, programs } = harness()
  t.after(() => c.prune(new Set()))
  for (const provider of ['gemini', 'opencode', 'agy']) {
    assert.throws(
      () =>
        c.start(provider, provider, process.cwd(), 'inspect', undefined, {
          plan: true,
          access: provider === 'agy' ? 'full-access' : 'yolo',
        }),
      /read-only Plan/,
    )
  }
  assert.deepEqual(programs, [])
})

test('An ACP agent gets a cancellation when too many permissions are waiting', async (t) => {
  const sent = []
  const results = { initialize: { protocolVersion: 1 }, 'session/new': { sessionId: 'ses_test01' } }
  const stdin = { writable: true, write(line) {
    const m = JSON.parse(line)
    sent.push(m)
    if (results[m.method]) queueMicrotask(() => rpc.receive({ id: m.id, result: results[m.method] }))
  } }
  const rpc = require('../acp.cjs').acp({ stdin }, 'opencode')
  t.after(() => rpc.dispose())
  const ends = []
  rpc.start({ cwd: process.cwd(), input: 'work', settings: {} }, () => {}, (e) => ends.push(e))
  while (!sent.some((m) => m.method === 'session/prompt')) await new Promise(setImmediate)
  const options = [{ optionId: 'yes', kind: 'allow_once', name: 'Allow once' }]
  const params = { sessionId: 'ses_test01', toolCall: { title: 'Run', rawInput: { command: 'pwd' } }, options }
  for (let id = 100; id <= 228; id++) rpc.receive({ id, method: 'session/request_permission', params })
  assert.deepEqual(sent.at(-1), { jsonrpc: '2.0', id: 228, result: { outcome: { outcome: 'cancelled' } } })
  assert.equal(sent.filter((m) => m.id >= 100).length, 1)
  assert.deepEqual(ends, [])
})
