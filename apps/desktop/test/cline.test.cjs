// SPDX-License-Identifier: GPL-3.0-or-later
require('./fixture-path.cjs')
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { setTimeout: sleep } = require('node:timers/promises')
const { chat, argumentsFor, providers } = require('../chat.cjs')
const { chatCatalog } = require('../chat-catalog.cjs')
const { directProgram } = require('../cline.cjs')
const fixture = require('./cline-fixture.cjs')
async function until(predicate) {
  for (let i = 0; i < 250; i++) {
    const value = predicate()
    if (value) return value
    await sleep(20)
  }
  throw Error('Fixture timed out')
}
function setup(t, mode, options = {}) {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-cline-test-'))
  const target = path.join(cwd, 'target')
  const events = [],
    launches = []
  const spawn = (file, args, opts) => {
    const child = fixture(file, args, {
      ...opts,
      env: {
        ...opts.env,
        FLOWMUX_TEST_CLINE: mode,
        FLOWMUX_TEST_CLINE_TARGET: target,
      },
    })
    launches.push({ child, args, opts })
    return child
  }
  const worker = chat(
    (e) => events.push(e),
    spawn,
    () => options,
  )
  t.after(async () => {
    worker.prune(new Set())
    await until(() =>
      launches.every(({ child }) => child.exitCode != null || child.signalCode != null),
    )
    fs.rmSync(cwd, { recursive: true, force: true })
  })
  return { worker, events, launches, cwd, target, spawn }
}

test('Cline guards argv prompts, unsupported settings and resumable identities', async (t) => {
  assert.ok(providers.includes('cline'))
  assert.deepEqual(argumentsFor('cline', '1796100943648_fixture'), [
    '--json',
    '--auto-approve',
    'false',
    '--id',
    '1796100943648_fixture',
  ])
  for (const id of ['-option', '../escape', 'conv_unresumable'])
    assert.throws(() => argumentsFor('cline', id), /session/i)
  for (const settings of [
    { plan: true },
    { access: 'full-access' },
    { model: 'test' },
    { effort: 'high' },
    { forkFrom: 'x' },
  ])
    assert.throws(() => argumentsFor('cline', null, settings), /CLI settings/)
  const { worker, launches, events, cwd } = setup(t)
  assert.throws(() => worker.start('id', 'cline', cwd, 'prompt\0bad'), /NUL/)
  assert.throws(
    () => worker.start('id', 'cline', cwd, 'prompt', null, { files: ['image'] }),
    /attachments/,
  )
  const prompt = '--help & echo "injection" %PATH% $HOME `command`\n한글'
  worker.start('id', 'cline', cwd, prompt)
  await until(() => events.some((e) => e.status === 'done'))
  assert.deepEqual(launches[0].args, ['--json', '--auto-approve', 'false', '--', prompt])
  assert.equal(launches[0].opts.shell, undefined)
  assert.equal(launches[0].opts.env.FLOWMUX_PANE_ID, undefined)
  assert.equal(fs.existsSync(launches[0].opts.env.CLINE_TOOL_APPROVAL_DIR), false)
})

test('Cline streams text and tools, saves the final once, and resumes after process flush', async (t) => {
  const { worker, events, launches, cwd } = setup(t, 'flush')
  worker.start('id', 'cline', cwd, 'first')
  await until(() => events.some((e) => e.delta))
  assert.equal(worker.busy('id'), true)
  assert.throws(
    () => worker.start('id', 'cline', cwd, 'too early', '1796100943648_fixture'),
    /Invalid chat turn/,
  )
  await until(() => events.some((e) => e.status === 'done'))
  assert.deepEqual(
    events.filter((e) => e.delta).map((e) => e.delta),
    ['Cline fixture ', 'response'],
  )
  assert.equal(events.filter((e) => e.text).length, 1)
  assert.equal(events.find((e) => e.turn).turn.answer, 'Cline fixture response')
  assert.deepEqual(events.find((e) => e.turn).stats.usage, {
    input_tokens: 12,
    output_tokens: 3,
    cost: 0.01,
  })
  const tools = events.filter((e) => e.work).map((e) => e.work)
  assert.deepEqual(
    tools.map((e) => e.running),
    [true, false],
  )
  assert.equal(tools[1].kind, 'read')
  assert.match(tools[1].detail, /fixture.txt/)
  worker.start('id', 'cline', cwd, 'again', '1796100943648_fixture')
  await until(() => events.filter((e) => e.status === 'done').length === 2)
  assert.deepEqual(launches[1].args, [
    '--json',
    '--auto-approve',
    'false',
    '--id',
    '1796100943648_fixture',
    '--',
    'again',
  ])
  assert.notEqual(
    launches[0].opts.env.CLINE_TOOL_APPROVAL_DIR,
    launches[1].opts.env.CLINE_TOOL_APPROVAL_DIR,
  )
})

test('Cline retries partial approval files and supports allow, deny, typed questions and stale answers', async (t) => {
  const { worker, events, cwd } = setup(t, 'permissions')
  worker.start('id', 'cline', cwd, 'permissions')
  const allow = await until(() => events.find((e) => e.approval)?.approval)
  assert.deepEqual(allow.labels, ['Allow', 'Deny'])
  assert.match(allow.detail, /echo fixture/)
  assert.throws(() => worker.answer('other-tab', allow.key, 'Allow'), /No pending/)
  worker.answer('id', allow.key, 'Allow')
  assert.throws(() => worker.answer('id', allow.key, 'Allow'), /no longer/)
  const deny = await until(
    () => events.find((e) => e.approval?.detail?.includes('write_to_file'))?.approval,
  )
  worker.answer('id', deny.key, 'Deny')
  const question = await until(() => events.find((e) => e.approval?.questions)?.approval)
  assert.equal(question.title, 'Question from Cline')
  assert.deepEqual(
    question.questions[0].options.map((o) => o.label),
    ['Local', 'Offline'],
  )
  assert.throws(() => worker.answer('id', question.key, 'Answer', ['']), /Answer every/)
  worker.answer('id', question.key, 'Answer', ['Local answer'])
  await until(() => events.some((e) => e.status === 'done'))
  assert.equal(events.filter((e) => e.receipt).length, 3)
})

test('Cline auto approval uses the saved per-agent preference and can refresh while waiting', async (t) => {
  const options = { chat_auto_allow: true, chat_auto_allow_agents: ['Codex'] }
  const { worker, events, cwd } = setup(t, 'auto', options)
  worker.start('id', 'cline', cwd, 'auto')
  await until(() => events.some((e) => e.approval))
  options.chat_auto_allow_agents.push('Cline')
  worker.refreshPermissions()
  await until(() => events.some((e) => e.status === 'done'))
  assert.ok(events.some((e) => e.activity?.includes('Automatically allowed once')))
})

test('Cline reports final-only results, missing results, failures, abort and stderr', async (t) => {
  for (const [mode, status, error] of [
    ['final-only', 'done'],
    ['missing', 'blocked', /without a result/],
    ['failed', 'blocked', /Fixture turn failed/],
    ['aborted', 'blocked', /stopped/],
    ['crash', 'blocked', /^Fixture CLI failure$/],
  ])
    await t.test(mode, async (t) => {
      const { worker, events, cwd } = setup(t, mode)
      worker.start('id', 'cline', cwd, mode)
      const last = await until(() => events.find((e) => e.status === status))
      if (error) assert.match(last.error, error)
      else assert.equal(events.find((e) => e.turn).turn.answer, 'Cline fixture response')
    })
})

test(
  'Cline rejects symlink approval requests without touching their target',
  { skip: process.platform === 'win32' },
  async (t) => {
    const { worker, events, cwd, target } = setup(t, 'symlink')
    fs.writeFileSync(
      target,
      JSON.stringify({
        requestId: 'attack',
        toolName: 'execute_command',
        input: {},
      }),
    )
    const original = fs.readFileSync(target, 'utf8')
    worker.start('id', 'cline', cwd, 'symlink')
    const blocked = await until(() => events.find((e) => e.status === 'blocked'))
    assert.match(blocked.error, /Invalid Cline approval file/)
    assert.equal(fs.readFileSync(target, 'utf8'), original)
  },
)

test('Cline Stop clears approval, kills the process tree and removes its private directory', async (t) => {
  const { worker, events, launches, cwd, target } = setup(t, 'stop')
  worker.start('id', 'cline', cwd, 'stop')
  await until(() => events.some((e) => e.approval) && fs.existsSync(target))
  const prompt = events.find((e) => e.approval).approval
  worker.stop('id')
  await until(() => events.some((e) => e.status === 'idle' && e.activity === 'Stopped'))
  assert.equal(worker.busy('id'), false)
  assert.equal(fs.existsSync(launches[0].opts.env.CLINE_TOOL_APPROVAL_DIR), false)
  assert.throws(() => worker.answer('id', prompt.key, 'Allow'), /No pending/)
  const heartbeat = fs.readFileSync(target, 'utf8')
  await sleep(150)
  assert.equal(fs.readFileSync(target, 'utf8'), heartbeat)
  assert.equal(events.filter((e) => Object.hasOwn(e, 'approval')).at(-1).approval, null)
})

test('Cline help probe verifies --json, successful exit and timeout without a session', async (t) => {
  for (const mode of [undefined, 'bad-help', 'bad-exit', 'timeout'])
    await t.test(mode || 'supported', async (t) => {
      const { spawn, launches, cwd, target } = setup(t, mode)
      const timeoutMs = process.platform === 'win32' ? 2000 : 300
      const result = chatCatalog('cline', cwd, spawn, mode === 'timeout' ? timeoutMs : 5000)
      if (mode) await assert.rejects(result, /Cline/)
      else
        assert.deepEqual(await result, {
          models: [],
          efforts: [],
          access: { current: null, choices: [] },
        })
      assert.deepEqual(launches[0].args, ['--help'])
      assert.equal(launches[0].opts.env.CLINE_TOOL_APPROVAL_DIR, undefined)
      if (mode === 'timeout') {
        await until(() => launches[0].child.exitCode != null || launches[0].child.signalCode != null)
        const heartbeat = fs.readFileSync(target, 'utf8')
        await sleep(150)
        assert.equal(fs.readFileSync(target, 'utf8'), heartbeat)
      }
    })
})

test('Cline launch failures remove the private approval directory', async () => {
  let dir
  const sync = chat(
    () => {},
    (_file, _args, options) => {
      dir = options.env.CLINE_TOOL_APPROVAL_DIR
      throw Error('Launch rejected')
    },
  )
  assert.throws(() => sync.start('id', 'cline', os.tmpdir(), 'prompt'), /Launch rejected/)
  assert.equal(fs.existsSync(dir), false)
  const events = []
  const async = chat(
    (e) => events.push(e),
    (_file, args, options) => {
      dir = options.env.CLINE_TOOL_APPROVAL_DIR
      return require('node:child_process').spawn(path.join(dir, 'missing'), args, options)
    },
  )
  async.start('id', 'cline', os.tmpdir(), 'prompt')
  await until(() => events.some((e) => e.status === 'blocked') && !fs.existsSync(dir))
  assert.equal(async.busy('id'), false)
})

test('Windows npm Cline uses its Node entry without a shell and rejects arbitrary wrappers', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-cline-npm-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  const entry = path.join(dir, 'node_modules', 'cline-sr', 'cli.js')
  fs.mkdirSync(path.dirname(entry), { recursive: true })
  fs.writeFileSync(entry, '')
  const file = path.join(dir, 'cline.cmd')
  fs.writeFileSync(file, '@"%_prog%" "%dp0%\\node_modules\\cline-sr\\cli.js" %*')
  assert.deepEqual(directProgram({ file, shell: true }, { file: 'node.exe' }), {
    file: 'node.exe',
    prefix: [entry],
  })
  const extensionless = path.join(path.dirname(entry), 'cline')
  fs.writeFileSync(extensionless, '#!/usr/bin/env node\n')
  fs.writeFileSync(
    file,
    'IF EXIST "%dp0%\\node.exe" (\n@"%_prog%" "%dp0%\\node_modules\\cline-sr\\cline" %*',
  )
  assert.deepEqual(directProgram({ file, shell: true }, { file: 'node.exe' }), {
    file: 'node.exe',
    prefix: [extensionless],
  })
  fs.writeFileSync(file, '@echo %*')
  assert.throws(() => directProgram({ file, shell: true }, { file: 'node.exe' }), /standard npm/)
  fs.writeFileSync(file, '@"%_prog%" "%dp0%\\node_modules\\..\\bad.js" %*')
  assert.throws(() => directProgram({ file, shell: true }, { file: 'node.exe' }), /standard npm/)
})
