// SPDX-License-Identifier: GPL-3.0-or-later
// A local fixture stands in for the providers. No hook config or user
// credentials are needed, and no existing CLI is replaced.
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
for (const agent of ['codex', 'claude']) {
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-hooks-'))
  console.log(agent, profile)
  const root = path.join(profile, 'fixture')
  fs.mkdirSync(root)
  fs.writeFileSync(path.join(root, 'fixture.ok'), '')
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
  const run = spawnSync(require('electron'), ['.', '--integration-test'], {
    windowsHide: true,
    stdio: 'inherit',
    timeout: 55000,
    env,
  })
  if (run.error) throw run.error
  if (run.status !== 0) process.exit(run.status || 1)
  if (!process.env.FLOWMUX_CAPTURE)
    fs.rmSync(profile, { recursive: true, force: true, maxRetries: 4 })
}
