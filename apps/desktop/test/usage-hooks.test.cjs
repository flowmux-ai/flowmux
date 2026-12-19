// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { profile } = require('../profile.cjs')
const { owner, record } = require('../usage.cjs')
const { codex } = require('../codex.cjs')
const { manager } = require('../skills.cjs')
const { windowsHooks, trust } = require('../hook-setup.cjs')
function dir(t) {
  const root = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-check-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 4 }))
  return root
}
test('cold Codex usage counts this turn only, even with repeated reports', () => {
  for (const usageTotal of [undefined, { input: 80, output: 20 }]) {
    const events = []
    const rpc = codex({ stdin: { writable: true, write: () => {} } })
    rpc.start(
      { resume: 'test', input: 'test', settings: { usageTotal }, cwd: process.cwd() },
      (e) => events.push(e),
      (error) => assert.ifError(error),
    )
    for (const [i, result] of [
      {},
      {},
      { thread: { id: 'test' } },
      { turn: { id: 'turn' } },
    ].entries())
      rpc.receive({ id: i + 1, result })
    const event = (method, data) =>
      rpc.receive({ method, params: { threadId: 'test', turnId: 'turn', ...data } })
    for (const n of [100, 100, 120])
      event('thread/tokenUsage/updated', {
        tokenUsage: {
          total: { inputTokens: n, outputTokens: 24 },
          last: { inputTokens: 10, outputTokens: 1 },
        },
      })
    event('turn/completed', { turn: { id: 'turn', status: 'completed' } })
    assert.deepEqual(
      events.filter((e) => e.usage).map((e) => e.usage),
      [{ input_tokens: usageTotal ? 40 : 30, output_tokens: usageTotal ? 4 : 1 }],
    )
    assert.deepEqual(events.find((e) => e.usageTotal).usageTotal, { input: 120, output: 24 })
  }
})
test('provider and account totals survive reload without charging forks or duplicate checkpoints', (t) => {
  const root = dir(t)
  const settings = profile(root, true, {})
  const email = 'local@example.invalid'
  for (const provider of ['codex', 'claude']) {
    const session = { sessionId: provider, provider, cwd: root }
    const stats = {
      owner: owner(provider, { email }),
      usage: {
        input_tokens: 11,
        output_tokens: 3,
        ...(provider === 'claude' ? { cost: 0.01 } : {}),
      },
    }
    for (let i = 0; i < 2; i++)
      settings.remember(session, { prompt: 'test', answer: 'OK', stats, checkpoint: 'one' })
    settings.remember(
      { ...session, sessionId: provider + 'fork', parentId: provider },
      null,
      settings.transcript(provider),
    )
  }
  const rows = profile(root, true, {}).accountUsage()
  assert.deepEqual(
    rows.map((r) => [r.input, r.output, r.cost, r.missing]),
    [
      [11, 3, 0, 1],
      [11, 3, 0.01, 0],
    ],
  )
  assert.notEqual(rows[0].account, rows[1].account)
  assert.notEqual(owner('claude', { email }), owner('claude', { email: 'new@example.invalid' }))
  assert.ok(!fs.readFileSync(path.join(root, 'account-usage.json'), 'utf8').includes(email))
})
test('An account lookup timeout across restarts does not double bill a checkpoint', (t) => {
  const root = dir(t)
  const usage = { input_tokens: 8, output_tokens: 2, cost: 0.03 }
  const save = (provider, sessionId, account, checkpoint = 'turn') =>
    profile(root, true, {}).remember(
      { provider, sessionId, cwd: root },
      { prompt: 'test', answer: 'ok', checkpoint, stats: { owner: account, usage } },
    )
  save('codex', 'one', 'account1')
  save('codex', 'one', undefined)
  save('codex', 'two', undefined)
  save('codex', 'two', 'account2')
  save('codex', 'one', 'account2', 'next')
  save('claude', 'one', 'account1')
  const rows = profile(root, true, {}).accountUsage()
  assert.equal(rows.length, 4)
  for (const row of rows) assert.deepEqual([row.input, row.output, row.cost], [8, 2, 0.03])
})

test('Older receipts survive rotation, restart and a changed account lookup', (t) => {
  const root = dir(t)
  const session = { sessionId: 'sensitive-session', provider: 'claude', cwd: root }
  const usage = { input_tokens: 1, output_tokens: 2, cost: 0.01 }
  const ledger = {}
  const archive = path.join(root, 'usage-receipts.sqlite')
  for (let i = 0; i < 1050; i++) {
    const turn = { checkpoint: 'private-' + i, stats: { usage } }
    assert.equal(record(ledger, session, turn, archive), true)
  }
  const file = path.join(root, 'account-usage.json')
  fs.writeFileSync(file, JSON.stringify(ledger))
  const settings = profile(root, true, {})
  for (const i of [0, 255, 256, 512, 1049]) {
    settings.remember(session, {
      prompt: 'test',
      answer: 'ok',
      checkpoint: 'private-' + i,
      stats: { owner: 'identified', usage },
    })
  }
  assert.equal(settings.accountUsage().length, 1)
  assert.equal(settings.accountUsage()[0].input, 1050)
  assert.ok(ledger['claude-unknown'].recent.length <= 512)
  const data = fs.readFileSync(archive)
  assert.ok(!data.includes('sensitive-session') && !data.includes('private-'))
})

test('registration does not imply trust and Windows setup preserves other commands', () => {
  const hook = { type: 'command', command: 'ordinary' }
  const doc = { hooks: { Stop: [{ hooks: [hook] }] } }
  const setup = () => windowsHooks(doc, 'codex', 'C:/Program Files/Flowmux/flowmuxctl.exe')
  const before = JSON.stringify(setup())
  assert.equal(JSON.stringify(setup()), before)
  assert.equal(doc.hooks.Stop[0].hooks[0], hook)
  const rows = Object.entries(doc.hooks).map(([eventName, groups]) => ({
    ...groups.at(-1).hooks[0],
    eventName,
    enabled: true,
    trustStatus: 'trusted',
  }))
  assert.match(trust(rows), /10\/10/)
  rows[0].trustStatus = 'modified'
  assert.match(trust(rows), /Review/)
  assert.throws(() => windowsHooks({ disableAllHooks: true }, 'claude', 'x'))
})
test('Windows setup refreshes a moved CLI path in place and keeps neighbouring handlers', () => {
  const old = '"C:/Old/flowmuxctl.exe" hooks codex stop'
  const user = { type: 'command', command: 'ordinary' }
  const doc = {
    hooks: {
      Stop: [
        { matcher: '', hooks: [user, { type: 'command', command: old, timeout: 1 }] },
        { matcher: '', hooks: [{ type: 'command', command: old, timeout: 5 }] },
      ],
      SessionEnd: [{ hooks: [{ type: 'command', command: old.replace('stop', 'session-end') }] }],
    },
  }
  windowsHooks(doc, 'codex', 'C:\\New\\flowmuxctl.exe')
  const fresh = '"C:/New/flowmuxctl.exe" hooks codex '
  assert.deepEqual(doc.hooks.Stop, [
    { matcher: '', hooks: [user, { type: 'command', command: fresh + 'stop', timeout: 5 }] },
  ])
  assert.deepEqual(doc.hooks.SessionEnd, [
    { matcher: '', hooks: [{ type: 'command', command: fresh + 'session-end', timeout: 3 }] },
  ])
})
test('setup refuses Codex hooks disabled in config.toml before writing a backup', async (t) => {
  const home = dir(t)
  const codexHome = path.join(home, '.codex')
  fs.mkdirSync(codexHome)
  fs.writeFileSync(path.join(codexHome, 'hooks.json'), '{}')
  fs.writeFileSync(path.join(codexHome, 'config.toml'), 'allow_managed_hooks_only = true\n')
  const tool = manager(home, { HOME: home, CODEX_HOME: codexHome })
  await assert.rejects(tool.setupHooks('Codex'), /disabled in config\.toml/)
  assert.deepEqual(fs.readdirSync(codexHome).sort(), ['config.toml', 'hooks.json'])
})
test('setup updates only the selected provider in an isolated home and leaves a backup', async (t) => {
  const home = dir(t)
  const env = {
    ...process.env,
    HOME: home,
    USERPROFILE: home,
    CODEX_HOME: path.join(home, '.codex'),
    CLAUDE_CONFIG_DIR: path.join(home, '.claude'),
  }
  const tool = manager(home, env)
  const original = JSON.stringify({
    hooks: { Stop: [{ matcher: '', hooks: [{ type: 'command', command: 'other' }] }] },
  })
  for (const [name, folder, file] of [
    ['Codex', env.CODEX_HOME, 'hooks.json'],
    ['Claude Code', env.CLAUDE_CONFIG_DIR, 'settings.json'],
  ]) {
    fs.mkdirSync(folder, { recursive: true })
    const target = path.join(folder, file)
    fs.writeFileSync(target, original)
    const { backups } = await tool.setupHooks(name)
    assert.equal(fs.readFileSync(backups[0], 'utf8'), original)
    const saved = JSON.parse(fs.readFileSync(target, 'utf8'))
    assert.ok(saved.hooks.Stop.some((group) => group.hooks.some((h) => h.command === 'other')))
    assert.ok(saved.hooks.SessionStart.length)
    assert.match((await tool.checkTeam())[name], /lifecycle entries found/)
  }
  await assert.rejects(tool.setupHooks('unknown'))
})
test('setup reaches every GTK hook provider, skips missing ones and keeps only changed backups', async (t) => {
  const home = dir(t)
  // Isolate every provider path the CLI resolves from the environment.
  const env = { HOME: home, XDG_CONFIG_HOME: path.join(home, '.config'), PATH: '' }
  const tool = manager(home, env)
  const rows = (await tool.scan())[0].rows
  assert.equal(rows.find((r) => r.agent === 'Cline').hooks, path.join(home, '.cline', 'hooks'))
  const gemini = path.join(home, '.gemini', 'settings.json')
  fs.mkdirSync(path.dirname(gemini))
  fs.writeFileSync(gemini, JSON.stringify({ theme: 'user' }))
  const first = await tool.setupHooks('Gemini CLI')
  assert.equal(first.skipped, false)
  assert.equal(JSON.parse(fs.readFileSync(first.backups[0], 'utf8')).theme, 'user')
  assert.ok(JSON.parse(fs.readFileSync(gemini, 'utf8')).hooks.AfterAgent.length)
  assert.deepEqual((await tool.setupHooks('Gemini CLI')).backups, [])
  fs.mkdirSync(path.join(env.XDG_CONFIG_HOME, 'opencode'), { recursive: true })
  await tool.setupHooks('OpenCode')
  assert.ok(fs.existsSync(rows.find((r) => r.agent === 'OpenCode').hooks))
  assert.deepEqual(await tool.setupHooks('Cline'), { backups: [], skipped: true })
  assert.ok(!fs.existsSync(path.join(home, '.cline')))
})
