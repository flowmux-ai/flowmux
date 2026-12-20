// SPDX-License-Identifier: GPL-3.0-or-later
// A local fixture stands in for the providers. No hook config or user
// credentials are needed, and no existing CLI is replaced.
const assert = require('node:assert/strict')
const { spawnSync } = require('node:child_process')
const fs = require('node:fs'),
  path = require('node:path'),
  os = require('node:os')
const suffix = process.platform === 'win32' ? '.exe' : ''
const target = path.resolve(process.env.CARGO_TARGET_DIR || '../../target', 'debug')
const [
  ,
  ,
  fixture = path.join(target, 'examples', 'hook_fixture' + suffix),
  cli = path.join(target, 'flowmux-desktop-ctl' + suffix),
] = process.argv
const restore = process.argv.includes('--restore')
function history(profile, root, agent) {
  const ids = ['31fb54ca-ac7c-43eb-a449-1cf605d73528', '2a2b0266-c3c6-42c7-9c81-fb56b83d92df']
  if (agent === 'opencode') {
    const dir = path.join(profile, '.local', 'share', 'opencode')
    fs.mkdirSync(dir, { recursive: true })
    const { DatabaseSync } = require('node:sqlite')
    const db = new DatabaseSync(path.join(dir, 'opencode.db'))
    db.exec(
      'CREATE TABLE message(id TEXT,session_id TEXT,data TEXT); CREATE TABLE part(id TEXT,message_id TEXT,session_id TEXT,time_created INTEGER,data TEXT)',
    )
    db.exec(
      'CREATE TABLE session(id TEXT,title TEXT,directory TEXT,time_updated INTEGER,parent_id TEXT,time_archived INTEGER)',
    )
    const insert = db.prepare('INSERT INTO session VALUES (?,?,?,?,NULL,NULL)')
    for (const id of ['ses_parent', 'ses_child', 'ses_unrelated'])
      insert.run(id, id, root, Date.now())
    db.close()
    return
  }
  const dir =
    agent === 'claude'
      ? path.join(profile, '.claude', 'projects', 'fixture')
      : path.join(profile, '.codex', 'sessions', '2026', '12', '13')
  fs.mkdirSync(dir, { recursive: true })
  for (const id of [...ids, 'b448d8d2-974c-46b9-9f2b-862f66246158']) {
    // No transcript includes lineage. Only the observed Flowmux fork can connect them.
    const entry =
      agent === 'claude'
        ? { type: 'user', sessionId: id, cwd: root, message: { role: 'user', content: 'Fixture' } }
        : { type: 'session_meta', payload: { id, cwd: root, source: 'cli' } }
    fs.writeFileSync(path.join(dir, id + '.jsonl'), JSON.stringify(entry) + '\n')
  }
}
const soak = Number(process.env.FLOWMUX_TEST_TEAM_SOAK_SECONDS || 0)
assert.ok(Number.isInteger(soak) && soak >= 0 && soak <= 86400)
assert.ok(!soak || (process.env.FLOWMUX_TEST_TEAM && !restore))
for (const scenario of restore ? ['stop', 'codex', 'claude', 'opencode'] : ['codex', 'claude']) {
  const agent = scenario === 'stop' ? 'codex' : scenario
  // Expand Windows 8.3 names such as RUNNER~1 so PowerShell's $pwd matches PATH.
  const profile = fs.realpathSync.native(
    fs.mkdtempSync(path.join(process.env.FLOWMUX_TEST_ROOT || os.tmpdir(), 'flowmux-hooks-')),
  )
  console.log(agent, profile)
  const root = path.join(profile, 'fixture')
  fs.mkdirSync(root)
  fs.writeFileSync(path.join(root, 'fixture.ok'), '')
  if (process.env.FLOWMUX_TEST_TEAM) {
    fs.writeFileSync(path.join(root, 'team.ok'), agent)
    if (soak && agent === 'codex') fs.writeFileSync(path.join(root, 'soak'), String(soak))
    fs.copyFileSync(fixture, path.join(root, (agent === 'codex' ? 'claude' : 'codex') + suffix))
  }
  fs.copyFileSync(fixture, path.join(root, agent + suffix))
  fs.copyFileSync(cli, path.join(root, 'flowmuxctl' + suffix))
  const env = {
    ...process.env,
    FLOWMUX_TEST_NATIVE: agent,
    FLOWMUX_DESKTOP_CWD: root,
    FLOWMUX_DESKTOP_PROFILE: profile,
  }
  const key = Object.keys(env).find((k) => k.toUpperCase() === 'PATH')
  env[key] = [root, env[key]].join(path.delimiter)
  delete env.ELECTRON_RUN_AS_NODE
  function launch(mode) {
    if (mode) env.FLOWMUX_TEST_HANDOFF = mode
    if (restore && process.platform !== 'win32') env.FLOWMUX_DESKTOP_SHELL = '/bin/sh'
    const run = spawnSync(require('electron'), ['.', '--integration-test'], {
      windowsHide: true,
      stdio: 'inherit',
      timeout: 55000 + soak * 1000,
      env,
    })
    if (env.FLOWMUX_TEST_TEAM && run.status !== 0) {
      for (const name of fs.readdirSync(root).filter((f) => f.endsWith('.error')))
        console.error(name, fs.readFileSync(path.join(root, name), 'utf8'))
    }
    if (run.error) throw run.error
    if (run.status !== 0) process.exit(run.status || 1)
  }
  if (scenario === 'stop') {
    launch('stop')
    assert.ok(!fs.existsSync(path.join(profile, 'terminal-agents.json')))
    launch('stopped')
    fs.rmSync(profile, { recursive: true, force: true, maxRetries: 4 })
    continue
  }
  launch(restore ? 'save' : null)
  if (env.FLOWMUX_TEST_TEAM && agent === 'codex') {
    fs.copyFileSync(path.join(root, 'saved-queue'), path.join(profile, 'team-queue.json'))
    launch('review')
  }
  if (restore) {
    const saved = path.join(profile, 'terminal-agents.json')
    const data = fs.readFileSync(saved, 'utf8')
    const [id] = Object.keys(JSON.parse(data))
    const binding = JSON.parse(data)[id]
    assert.equal(Object.keys(JSON.parse(data)).length, 1)
    assert.deepEqual(Object.keys(binding).sort(), ['agent', 'cwd', 'session', 'store'])
    assert.equal(binding.agent, agent)
    assert.equal(
      binding.session,
      agent === 'opencode' ? 'ses_child' : '2a2b0266-c3c6-42c7-9c81-fb56b83d92df',
    )
    const original = fs.readFileSync(path.join(root, 'source'), 'utf8')
    assert.notEqual(original, id)
    env.FLOWMUX_TEST_SAVED_SURFACE = id
    // Each startup consumes the previous clean exit's scrollback once.
    const saveHistory = () =>
      fs.writeFileSync(
        path.join(profile, 'history.json'),
        JSON.stringify({ [original]: 'PreviousShellHistory', [id]: 'PreviousAgentHistory' }),
      )
    saveHistory()
    launch('restore')
    assert(!fs.existsSync(saved))
    history(profile, root, agent)
    for (const name of ['resumed', 'finish-resume', 'resume-finished'])
      fs.unlinkSync(path.join(root, name))
    // Emulate opting out between a clean quit and the next launch.
    fs.writeFileSync(saved, data, { flag: 'wx', mode: 0o600 })
    fs.writeFileSync(
      path.join(profile, 'options.json'),
      JSON.stringify({ auto_resume_agent_sessions: false }),
    )
    saveHistory()
    launch('disabled')
    assert(!fs.existsSync(saved))
    console.log(
      agent,
      'one live binding restored, ended binding discarded and disabled setting respected',
    )
  }
  if (!process.env.FLOWMUX_CAPTURE)
    fs.rmSync(profile, { recursive: true, force: true, maxRetries: 4 })
}
