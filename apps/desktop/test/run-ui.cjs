// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { execFileSync, spawnSync } = require('node:child_process')
const profile = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-test-')))
if (process.env.FLOWMUX_TEST_FEATURES) {
  // Code Review needs an added text line even when HEAD only changes binary files.
  const cwd = path.join(profile, 'review')
  fs.mkdirSync(cwd)
  const git = (...args) => execFileSync('git', args, { cwd, windowsHide: true })
  git('init', '-q')
  fs.writeFileSync(path.join(cwd, 'sample.md'), 'Review this line\n')
  git('add', 'sample.md')
  git(
    '-c',
    'user.name=Test',
    '-c',
    'user.email=local@example.invalid',
    '-c',
    'commit.gpgsign=false',
    'commit',
    '-qm',
    'Add sample text',
  )
  process.env.FLOWMUX_DESKTOP_CWD = cwd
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
