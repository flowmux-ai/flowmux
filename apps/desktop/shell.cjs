// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path').win32

// Only consult installation directories. Never resolve a bare executable
// against the workspace, a relative PATH entry, a shim or a network share.
function windowsShell(env, cwd, isFile = regularFile) {
  if (env.FLOWMUX_DESKTOP_SHELL) return env.FLOWMUX_DESKTOP_SHELL
  const programFiles = env.ProgramW6432 || env.ProgramFiles || 'C:\\Program Files'
  const candidates = [path.join(programFiles, 'PowerShell', '7')]
  for (const entry of (env.Path || env.PATH || '').split(';')) {
    const dir = entry.trim().replace(/^"(.*)"$/, '$1')
    if (/(?:^|[\\/])(?:powershell(?:[\\/]7)?|pwsh)[\\/]?$/i.test(dir)) candidates.push(dir)
  }
  const workspace = path.resolve(cwd).toLowerCase()
  for (const dir of new Set(candidates)) {
    if (!/^[a-z]:[\\/]/i.test(dir)) continue
    const resolved = path.resolve(dir).toLowerCase()
    if (resolved === workspace || resolved.startsWith(workspace + '\\')) continue
    if (
      ['pwsh.exe', 'pwsh.dll', 'System.Management.Automation.dll'].every((file) =>
        isFile(path.join(dir, file)),
      )
    )
      return path.join(dir, 'pwsh.exe')
  }
  return path.join(
    env.SystemRoot || 'C:\\Windows',
    'System32',
    'WindowsPowerShell',
    'v1.0',
    'powershell.exe',
  )
}

function regularFile(file) {
  try {
    return fs.statSync(file).isFile()
  } catch {
    return false
  }
}

module.exports = { windowsShell }
