// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')
const { app } = require('electron')

// Windows process name suffixes change between samples. Identify the app's
// GPU and renderer processes by PID without saving command lines.
module.exports = async function measure(name, tabs, settleMs, state) {
  await delay(settleMs)
  const file = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, name)
  const roles = Object.fromEntries(app.getAppMetrics().map(({ pid, type }) => [pid, type]))
  // PowerShell helpers can run alongside a terminal. Count only PTYs but
  // include helpers in the total working set.
  const shells = Object.values(state().pids)
  require('node:assert/strict').equal(new Set(shells).size, tabs, name)
  fs.writeFileSync(file + '.tmp', JSON.stringify({ pid: process.pid, tabs, roles, shells }))
  fs.renameSync(file + '.tmp', file + '.stage')
  for (let i = 0; i < 500; i++) {
    if (fs.existsSync(file + '.ok')) return
    await delay(60)
  }
  throw Error('No benchmark acknowledgement for ' + name)
}
