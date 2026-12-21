// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { execFileSync } = require('node:child_process')
const { setTimeout: delay } = require('node:timers/promises')
const file = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'chat-cli.json')
function report(name, value) {
  fs.writeFileSync(name + '.tmp', JSON.stringify(value))
  fs.renameSync(name + '.tmp', name)
}

// Run inside the persistent fixture, with the same environment a Codex command inherits.
exports.probe = async (thread) => {
  try {
    const env = { ...process.env, CODEX_THREAD_ID: thread }
    const cli = env.FLOWMUX_BUNDLED_CLI_PATH
    const run = (args, extra) => JSON.parse(execFileSync(cli, ['--json', ...args], {
      env: { ...env, ...extra }, timeout: 10000, windowsHide: true, stdio: 'pipe',
    }))
    const before = run(['identify', '--session', thread])
    report(file, before)
    for (let i = 0; i < 200 && !fs.existsSync(file + '.moved'); i++) await delay(50)
    const origin = run(['identify', '--session', thread])
    assert.deepEqual(run(['identify']), origin)
    const rejected = /No matching live chat session/
    assert.throws(() => run(['identify', '--session', 'wrong'], { CODEX_THREAD_ID: 'wrong' }), rejected)
    assert.throws(() => run(['identify'], { FLOWMUX_CHAT_INSTANCE: require('node:crypto').randomUUID() }), rejected)
    const team = JSON.parse(execFileSync(process.platform === 'win32' ? 'python' : 'python3',
      [path.resolve(__dirname, '../../../.agents/skills/flowmux-team/scripts/team.py'), 'context'],
      { env, timeout: 15000, windowsHide: true, stdio: 'pipe' }))
    assert.equal(team.pane, origin.pane)
    assert.equal(team.workspace, origin.workspace)
    const browser = run(['browser', 'open', 'about:blank']).browser_pane_opened
    report(file + '.done', { ...origin, browser })
  } catch (error) {
    report(fs.existsSync(file) ? file + '.done' : file, { error: error.message })
    throw error
  }
}

exports.run = async ({ js, state, count }) => {
  const send = q => js('window.flowmux.send(' + JSON.stringify(q) + ')')
  const current = () => state().spaces.find(w => w.id === state().current)
  const pane = current().focus
  await send({ op: 'surface', pane, kind: 'chat', value: 'codex' })
  await count('.compose textarea', 1)
  const id = current().root.content.active
  const workspace = require('node:crypto').randomUUID()
  await js('window.flowmux.service(' + JSON.stringify({ op: 'chat', id, prompt: 'Later message' }) + ')')
  for (let i = 0; i < 400 && !fs.existsSync(file); i++) await delay(50)
  const before = JSON.parse(fs.readFileSync(file))
  assert.ifError(before.error)
  assert.equal(before.pane, pane)
  assert.equal(before.surface, id)
  await send({ op: 'extract', id, workspace })
  for (let i = 0; i < 100 && state().current !== workspace; i++) await delay(50)
  assert.equal(state().current, workspace)
  const moved = current().focus
  assert.notEqual(moved, pane)
  fs.writeFileSync(file + '.moved', '')
  for (let i = 0; i < 500 && !fs.existsSync(file + '.done'); i++) await delay(50)
  const after = JSON.parse(fs.readFileSync(file + '.done'))
  assert.ifError(after.error)
  assert.equal(after.workspace, workspace)
  assert.equal(after.surface, id)
  assert.equal(after.pane, moved)
  assert.equal(current().root.second.id, after.browser.pane)
  console.log('Live chat identity, rejected stale sessions, Team context and browser followed a moved tab')
}
