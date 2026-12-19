// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const path = require('node:path')
const fs = require('node:fs/promises')
const { manager } = require('../skills.cjs')
async function folder(t) {
  const home = await fs.mkdtemp(path.join(require('node:os').tmpdir(), 'flowmux-skills-'))
  t.after(() => fs.rm(home, { recursive: true, force: true, maxRetries: 4 }))
  return home
}
test('Skill updates and removal retain backups, unknown files and private overrides', async (t) => {
  const home = await folder(t)
  const tool = manager(home, { CLAUDE_CONFIG_DIR: path.join(home, 'custom') })
  const row = async () => (await tool.scan())[1].rows.find((r) => r.agent === 'Claude Code')
  const change = (action) => tool.change({ action, name: 'flowmux-team', agent: 'Claude Code' })
  const root = path.join(home, 'custom', 'skills', 'flowmux-team')
  const file = path.join(root, 'SKILL.md')
  const script = path.join(root, 'scripts', 'team.py')
  assert.equal((await row()).status, 'Install')
  await change('install')
  assert.equal((await row()).status, 'Up to date')
  const original = await fs.readFile(script)
  await fs.writeFile(script, 'user edit')
  await fs.unlink(path.join(root, 'references', 'sample.md'))
  await fs.writeFile(path.join(root, 'notes.txt'), 'notes')
  assert.equal((await row()).status, 'Update')
  const [scriptBackup] = await change('install')
  assert.equal(await fs.readFile(scriptBackup, 'utf8'), 'user edit')
  assert.deepEqual(await fs.readFile(script), original)
  assert.equal((await row()).status, 'Up to date')
  await fs.writeFile(file, 'custom entry')
  const [saved] = await change('remove')
  assert.equal(await fs.readFile(saved, 'utf8'), 'custom entry')
  assert.equal(await fs.readFile(path.join(root, 'notes.txt'), 'utf8'), 'notes')
  assert.equal((await row()).status, 'Install')
  await assert.rejects(fs.stat(script), { code: 'ENOENT' })
})
test('Skill manager rejects unknown names and linked directories before any change', async (t) => {
  const home = await folder(t)
  const tool = manager(home)
  const link = path.join(home, '.agents')
  const other = await folder(t)
  await fs.symlink(other, link, process.platform === 'win32' ? 'junction' : 'dir')
  const change = (name, agent = 'Codex') => tool.change({ name, agent, action: 'install' })
  await assert.rejects(change('../'), /Unknown/)
  await assert.rejects(change('flowmux-team', 'Cline'), /Unknown/)
  await assert.rejects(change('flowmux-browser'), /Linked/)
  assert.deepEqual(await fs.readdir(other), [])
})
test('Team preflight recognizes native event tables without running providers or changing settings', async (t) => {
  const home = await folder(t)
  const env = {
    PATH: home,
    CODEX_HOME: path.join(home, 'custom'),
    CLAUDE_CONFIG_DIR: path.join(home, 'user'),
  }
  const tool = manager(home, env)
  const suffix = process.platform === 'win32' ? '.cmd' : ''
  await fs.writeFile(path.join(home, 'codex' + suffix), '# flowmux agent wrapper shim', {
    mode: 0o755,
  })
  await fs.writeFile(path.join(home, 'claude' + suffix), 'provider', { mode: 0o755 })
  const initial = await tool.checkTeam()
  assert.match(initial.Codex, /Install codex/)
  assert.match(initial['Claude Code'], /claude found/)
  assert.match(initial['Gemini CLI'], /Python 3.9\+ required/)
  assert.match(initial['Gemini CLI'], /Team lead and worker supported/)
  assert.doesNotMatch(initial.Codex, /Team lead and worker/)
  const hooks = {}
  for (const { name, action, matcher, timeout } of require('../dist/hook-events.json').codex) {
    const command =
      'flowmux hooks codex ' +
      action +
      ' ${FLOWMUX_PANE_ID:+--pane=$FLOWMUX_PANE_ID} ${FLOWMUX_SURFACE_ID:+--surface=$FLOWMUX_SURFACE_ID}  # flowmux-hook'
    hooks[name] = [{ matcher, hooks: [{ type: 'command', command, timeout }] }]
  }
  await fs.mkdir(env.CODEX_HOME)
  const file = path.join(env.CODEX_HOME, 'hooks.json')
  const payload = JSON.stringify({ hooks })
  await fs.writeFile(file, payload)
  const agy = path.join(home, '.gemini', 'config')
  await fs.mkdir(agy, { recursive: true })
  await fs.writeFile(path.join(agy, 'config.json'), '{"plugins":{"flowmux":{"enabled":false}}}')
  await fs.mkdir(env.CLAUDE_CONFIG_DIR)
  await fs.writeFile(path.join(env.CLAUDE_CONFIG_DIR, 'settings.json'), 'bad-json-sensitive-data')
  const info = await tool.checkTeam()
  assert.match(info.Codex, /lifecycle entries found/)
  assert.match(info['Antigravity CLI (agy)'], /explicitly disabled/)
  assert.match(info['Claude Code'], /Cannot read settings.json/)
  assert.doesNotMatch(info['Claude Code'], /sensitive-data/)
  assert.equal(await fs.readFile(file, 'utf8'), payload)
  hooks.Stop[0].hooks[0].async = true
  await fs.writeFile(file, JSON.stringify({ hooks }))
  assert.match((await tool.checkTeam()).Codex, /need setup/)
})
test('A newer app version refreshes only installed skills, once, and keeps edits in backups', async (t) => {
  const home = await folder(t)
  const tool = manager(home)
  const record = path.join(home, 'state', 'installed-skill-version')
  const root = (agent) => path.join(home, agent, 'skills')
  const entry = path.join(root('.claude'), 'flowmux-browser', 'SKILL.md')
  await fs.mkdir(path.dirname(entry), { recursive: true })
  await fs.writeFile(entry, 'previous instructions')
  await fs.mkdir(path.join(root('.agents'), 'flowmux-team', 'scripts'), { recursive: true })
  await fs.writeFile(path.join(root('.agents'), 'flowmux-team', 'scripts', 'team.py'), 'left')
  await fs.mkdir(path.dirname(record))
  await fs.writeFile(record, '1.0.0')
  await tool.refreshInstalled(record, '1.0.0')
  assert.equal(await fs.readFile(entry, 'utf8'), 'previous instructions')
  await tool.refreshInstalled(record, '1.1.0')
  assert.equal(await fs.readFile(record, 'utf8'), '1.1.0')
  const browser = (await tool.scan())[0].rows
  assert.equal(browser.find((r) => r.agent === 'Claude Code').status, 'Up to date')
  assert.equal(browser.find((r) => r.agent === 'Codex').status, 'Install')
  const backups = (await fs.readdir(path.dirname(entry))).filter((f) => f.includes('backup'))
  assert.equal(backups.length, 1)
  // Leftover helpers without an entry point stay untouched.
  const team = path.join(root('.agents'), 'flowmux-team')
  assert.deepEqual(await fs.readdir(team), ['scripts'])
  assert.equal(await fs.readFile(path.join(team, 'scripts', 'team.py'), 'utf8'), 'left')
  await fs.writeFile(record, 'garbage')
  await assert.rejects(tool.refreshInstalled(record, '1.2.0'), /Invalid installed skill version/)
})

test('Desktop CLI skill selection checks drift before replacing only the requested manifest', async (t) => {
  const home = await folder(t)
  const { integrations } = manager(home)
  const target = { agent: ['claude-code'], skill: 'flowmux-browser' }
  const invoke = (action, force) => integrations({ ...target, action, force })
  assert.equal((await invoke('doctor')).ok, false)
  assert.equal((await invoke('install')).ok, true)
  const file = path.join(home, '.claude', 'skills', target.skill, 'SKILL.md')
  await fs.writeFile(file, 'local edits')
  await assert.rejects(invoke('install'), /--force/)
  assert.equal(await fs.readFile(file, 'utf8'), 'local edits')
  const result = await invoke('install', true)
  assert.equal(await fs.readFile(result.rows[0].backups[0], 'utf8'), 'local edits')
  assert.equal((await invoke('doctor')).ok, true)
  assert.equal((await invoke('uninstall')).ok, true)
  await assert.rejects(integrations({ ...target, action: 'install', agent: ['../unknown'] }))
})
