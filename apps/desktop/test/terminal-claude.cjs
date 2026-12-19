// SPDX-License-Identifier: GPL-3.0-or-later
// Opt-in test. The settings file belongs only to this invocation.
// Start the actual PTY host without Electron to exercise disconnected hooks.
const { profileHost } = require('../daemon.cjs')
const fs = require('node:fs'),
  path = require('node:path'),
  assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async (dir, env) => {
  const windows = process.platform === 'win32'
  const exe = process.env.FLOWMUX_TEST_TERMINAL_CLAUDE
  assert.ok(path.isAbsolute(exe) && fs.statSync(exe).isFile())
  const cli = path.resolve(
    process.env.FLOWMUX_TEST_CLI ||
      (windows ? 'bin/cli/flowmuxctl.exe' : '../../target/debug/flowmuxctl'),
  )
  assert.ok(fs.statSync(cli).isFile())
  const hooks = {}
  for (const [name, action] of Object.entries({
    SessionStart: 'session-start',
    UserPromptSubmit: 'prompt-submit',
    Stop: 'stop',
    SessionEnd: 'session-end',
  })) {
    hooks[name] = [
      {
        hooks: [
          {
            type: 'command',
            command: '"' + cli.replaceAll('\\', '/') + '" hooks claude ' + action,
            timeout: 6,
          },
        ],
      },
    ]
  }
  const root = path.join(dir, 'terminal')
  fs.mkdirSync(root)
  fs.writeFileSync(path.join(root, 'fixture.json'), JSON.stringify({ hooks }))
  const events = []
  let id
  const host = profileHost(root).connect(
    root,
    (event) => {
      if (event.spaces) id = event.spaces[0]?.root.content.active
      if (event.presence) events.push(event)
      if (event.bytes) {
        host.send({ op: 'ack', id: event.id })
      }
    },
    () => {},
    windows
      ? env
      : { ...env, SHELL: '/bin/sh', FLOWMUX_DESKTOP_SHELL: '/bin/sh', TEST_CLAUDE_EXE: exe },
  )
  try {
    for (let i = 0; i < 90 && !id; i++) await delay(70)
    assert.ok(id)
    await delay(800)
    const args =
      " --setting-sources user --settings ./fixture.json --strict-mcp-config --tools Read --output-format json -p 'loopback only'"
    const command = windows
      ? "& '" + exe.replaceAll("'", "''") + "'" + args + ' | Set-Content -Encoding utf8 reply.json'
      : '"$TEST_CLAUDE_EXE"' + args + ' > reply.tmp && mv reply.tmp reply.json'
    host.send({ op: 'input', id, data: command + '\r' })
    const reply = path.join(root, 'reply.json')
    for (let i = 0; i < 350 && !fs.existsSync(reply); i++) await delay(100)
    await delay(650)
    assert.ok(fs.existsSync(reply), 'Claude did not return an answer')
    const result = JSON.parse(fs.readFileSync(reply, 'utf8').replace(/^\uFEFF/, ''))
    assert.ok(result.result.includes('Claude'))
    const live = events.filter((e) => e.presence === id && e.sessionId === result.session_id)
    console.log(
      'Native events:',
      events.map((e) => [e.name, e.status, !!e.sessionId]),
    )
    assert.ok(live.some((e) => e.status === 'working'))
    assert.ok(events.some((e) => e.presence === id && e.sessionId === null))
    console.log('Installed Claude and native hook session IDs agree in a Flowmux terminal')
  } finally {
    await host.close()
  }
}
