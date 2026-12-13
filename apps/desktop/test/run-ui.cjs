// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { spawnSync } = require('node:child_process')
const profile = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-test-')))
if (process.env.FLOWMUX_TEST_SESSIONS) {
  // Exercise the real PTY launch without any provider installation or credentials.
  const win = process.platform === 'win32'
  const bin = path.join(profile, 'fixture-bin')
  fs.mkdirSync(bin)
  fs.writeFileSync(
    path.join(bin, win ? 'codex.cmd' : 'codex'),
    win
      ? '@echo off\r\n>resume-args.txt echo %*\r\n'
      : '#!/bin/sh\nprintf "%s\\n" "$*" > resume-args.txt\nread -r done\n',
    { mode: 0o755 },
  )
  const key = Object.keys(process.env).find((k) => k.toUpperCase() === 'PATH') || 'PATH'
  process.env[key] = [
    bin,
    ...(win ? [path.join(process.env.SystemRoot, 'System32')] : ['/usr/bin', '/bin']),
  ].join(path.delimiter)
}
const run = (env) =>
  spawnSync(require('electron'), ['.', '--integration-test'], {
    cwd: path.resolve(__dirname, '..'),
    stdio: 'inherit',
    windowsHide: true,
    // The feature pass captures over 30 scenes and waits for real PTY,
    // editor, chat and browser processes. Allow cold starts on WSL.
    timeout:
      process.env.FLOWMUX_TEST_OFFICE === 'events'
        ? 420000
        : process.env.FLOWMUX_TEST_FEATURES || process.env.FLOWMUX_TEST_BROWSER
          ? 120000
          : 60000,
    env: { ...process.env, FLOWMUX_DESKTOP_PROFILE: profile, ...env },
  })
let result = run()
if (
  !result.error &&
  result.status === 0 &&
  (process.env.FLOWMUX_TEST_FONTS ||
    process.env.FLOWMUX_TEST_UPDATES ||
    process.env.FLOWMUX_TEST_WORK)
)
  result = run({ FLOWMUX_TEST_REOPEN: '1' })
// Electron can handle the timeout signal and still return status 0. Never
// reopen a partial layout (its fixture server has already exited).
if (!result.error && result.status === 0 && process.env.FLOWMUX_TEST_FEATURES) {
  if (process.env.FLOWMUX_CAPTURE && !fs.existsSync(path.join(profile, 'features.json')))
    throw Error('Missing completed feature capture in ' + profile)
  result = run({ FLOWMUX_TEST_REOPEN: '1' })
}
if (result.error) throw result.error
if (result.status !== 0 || process.env.FLOWMUX_CAPTURE) console.log('Test profile', profile)
process.exitCode = result.status ?? 1
