// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { spawnSync } = require('node:child_process')
const profile = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-test-')))
if (process.env.FLOWMUX_TEST_CHAT_ISOLATION) {
  // Keep the systemd user bus reachable while isolating the window and its shell.
  const env = process.env
  if (env.XDG_RUNTIME_DIR) env.DBUS_SESSION_BUS_ADDRESS ||= 'unix:path=' + path.join(env.XDG_RUNTIME_DIR, 'bus')
  env.HOME = env.FLOWMUX_DESKTOP_CWD = profile
  env.SHELL = '/bin/sh'
  env.XDG_RUNTIME_DIR = path.join(profile, 'run')
  fs.mkdirSync(env.XDG_RUNTIME_DIR, { mode: 0o700 })
  for (const name of ['CONFIG', 'STATE', 'DATA', 'CACHE'])
    env['XDG_' + name + '_HOME'] = path.join(profile, name.toLowerCase())
}
if (process.env.FLOWMUX_TEST_SWITCH || process.env.FLOWMUX_TEST_WORK || process.env.FLOWMUX_TEST_NAVIGATION || process.env.FLOWMUX_TEST_OPTIONS)
  process.env.FLOWMUX_DESKTOP_CWD = profile
if (process.env.FLOWMUX_TEST_RICH || process.env.FLOWMUX_TEST_STREAM) process.env.FLOWMUX_DESKTOP_CWD = path.resolve(__dirname, '..')
if (process.env.FLOWMUX_TEST_FEATURES || process.env.FLOWMUX_TEST_SHORTCUTS) {
  process.env.FLOWMUX_DESKTOP_CWD = require('./review-fixture.cjs')(profile)
}
if (process.env.FLOWMUX_TEST_ORCHESTRATOR) {
  process.env.HOME = profile
  process.env.USERPROFILE = profile
  const dir = path.join(profile, '.gemini', 'antigravity-cli')
  fs.mkdirSync(dir, { recursive: true })
  fs.writeFileSync(
    path.join(dir, 'settings.json'),
    JSON.stringify({
      model: 'Orchestrator (Neon)',
      orchestrator: { planner: 'Gemini 4 Neon (Low)', executor: 'Gemini 4 Hydrogen (Low)' },
    }),
  )
}
if (process.env.FLOWMUX_TEST_SITE_TOOLS) {
  // Linux's profile discovery honors HOME and XDG_CONFIG_HOME. Keep both
  // under the disposable profile. Never enumerate a user's real profiles.
  if (process.platform !== 'linux')
    throw Error('This fixture requires Linux home directory overrides')
  process.env.HOME = profile
  process.env.XDG_CONFIG_HOME = path.join(profile, '.config')
  const dir = path.join(profile, '.mozilla', 'firefox', 'fixture.default')
  fs.mkdirSync(dir, { recursive: true })
  const db = new (require('node:sqlite').DatabaseSync)(path.join(dir, 'cookies.sqlite'))
  db.exec(
    "CREATE TABLE moz_cookies(host TEXT,name TEXT,value TEXT,path TEXT,expiry INTEGER,isSecure INTEGER,isHttpOnly INTEGER,sameSite INTEGER,originAttributes TEXT); INSERT INTO moz_cookies VALUES('127.0.0.1','sid','session-example','/',0,0,1,2,'')",
  )
  db.close()
}
if (process.env.FLOWMUX_TEST_SESSIONS) {
  // The user's agent wrappers may probe --help before invoking the real CLI.
  process.env.XDG_DATA_HOME = path.join(profile, 'data')
  // Exercise the real PTY launch without any provider installation or credentials.
  const win = process.platform === 'win32'
  // Publish only after the redirect closes. The UI waits for the file to exist.
  const bin = path.join(profile, 'fixture-bin')
  fs.mkdirSync(bin)
  fs.writeFileSync(
    path.join(bin, win ? 'codex.cmd' : 'codex'),
    win
      ? '@echo off\r\n>resume-args.tmp echo %*\r\nren resume-args.tmp resume-args.txt\r\n'
      : '#!/bin/sh\nprintf "%s\\n" "$*" > resume-args.tmp && mv resume-args.tmp resume-args.txt\nread -r done\n',
    { mode: 0o755 },
  )
  const key = Object.keys(process.env).find((k) => k.toUpperCase() === 'PATH') || 'PATH'
  process.env[key] = [
    bin,
    ...(win ? [path.join(process.env.SystemRoot, 'System32')] : ['/usr/bin', '/bin']),
  ].join(path.delimiter)
}
const baseEnv = { ...process.env }
delete baseEnv.FLOWMUX_DESKTOP_LAYOUT
delete baseEnv.FLOWMUX_DESKTOP_SOCKET
const windows = process.platform === 'win32'
const run = (env) =>
  spawnSync(require('electron'), ['.', '--integration-test'], {
    cwd: path.resolve(__dirname, '..'),
    stdio: 'inherit',
    windowsHide: process.env.FLOWMUX_TEST_VISIBLE !== '1',
    // The feature pass captures over 30 scenes and waits for real PTY,
    // editor, chat and browser processes. Allow cold starts on WSL and
    // repeated CLI process launches on Windows.
    timeout:
      process.env.FLOWMUX_TEST_OFFICE === 'events'
        ? 420000
        : process.env.FLOWMUX_TEST_FEATURES || process.env.FLOWMUX_TEST_BROWSER
          ? windows ? 360000 : 120000
          : process.env.FLOWMUX_TEST_STREAM || process.env.FLOWMUX_TEST_ACP && windows
            ? 180000
            : 60000,
    env: { ...baseEnv, FLOWMUX_DESKTOP_PROFILE: profile, ...env },
  })
let result = run()
if (
  !result.error &&
  result.status === 0 &&
  (process.env.FLOWMUX_TEST_FONTS ||
    process.env.FLOWMUX_TEST_SHORTCUTS === 'remap' ||
    process.env.FLOWMUX_TEST_OPTIONS ||
    (process.env.FLOWMUX_TEST_UPDATES && !process.env.FLOWMUX_TEST_USER_COPY) ||
    process.env.FLOWMUX_TEST_SWITCH ||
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
