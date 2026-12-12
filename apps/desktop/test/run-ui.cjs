// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { spawnSync } = require('node:child_process')
const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-test-'))
const run = (env) =>
  spawnSync(require('electron'), ['.', '--integration-test'], {
    cwd: path.resolve(__dirname, '..'),
    stdio: 'inherit',
    windowsHide: true,
    timeout: 60000,
    env: { ...process.env, FLOWMUX_DESKTOP_PROFILE: profile, ...env },
  })
let result = run()
if (result.status === 0 && process.env.FLOWMUX_TEST_FEATURES)
  result = run({ FLOWMUX_TEST_REOPEN: '1' })
if (result.error) throw result.error
if (result.status !== 0 || process.env.FLOWMUX_CAPTURE) console.log('Test profile', profile)
process.exitCode = result.status ?? 1
