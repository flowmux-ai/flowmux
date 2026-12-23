// SPDX-License-Identifier: GPL-3.0-or-later
// Project commands from a folder's cmux.json, as GTK's command palette lists
// them (flowmux-config's cmux_json). Comments are allowed outside strings.
const fs = require('node:fs')
const path = require('node:path')

function strip(text) {
  let out = '',
    string = false
  for (let i = 0; i < text.length; i++) {
    const c = text[i]
    if (string) {
      out += c
      if (c === '\\') out += text[++i] ?? ''
      else if (c === '"') string = false
    } else if (c === '"') {
      string = true
      out += c
    } else if (c === '/' && text[i + 1] === '/') {
      while (i < text.length && text[i] !== '\n') i++
      out += '\n'
    } else if (c === '/' && text[i + 1] === '*') {
      const end = text.indexOf('*/', i + 2)
      i = end < 0 ? text.length : end + 1
    } else out += c
  }
  return out
}
const quote = (value) => "'" + value.replaceAll("'", "'\\''") + "'"
const targets = ['focused_pane', 'split_down', 'split_right', 'new_surface']
function resolveWindowsPath(dir) {
  if (process.platform !== 'win32') return dir
  try {
    return fs.realpathSync.native(dir)
  } catch {
    return dir
  }
}
function shellLine({ cwd, env, run }, shell) {
  if ([cwd, ...env.flat(), ...run].some((v) => /[\x00-\x1f\x7f]/.test(v)))
    throw Error('Project commands must fit on one terminal line.')
  if (shell === 'powershell' || shell === 'pwsh') {
    const literal = (value) => "'" + value.replaceAll("'", "''") + "'"
    const invoke = '& ' + run.map(literal).join(' ')
    // Windows PowerShell 5.1 Set-Location -LiteralPath rejects 8.3 short paths
    // combined with wildcard characters such as brackets.
    const cd = 'Set-Location -LiteralPath ' + literal(resolveWindowsPath(cwd)) + ' -ErrorAction Stop'
    if (!env.length) return '& { ' + cd + '; ' + invoke + ' }'
    const save = [], set = [], restore = []
    for (const [key, value] of env) {
      if (!/^[A-Za-z_][A-Za-z_0-9]*$/.test(key)) throw Error('Invalid environment variable name')
      const variable = '$env:' + key
      save.push('$saved' + save.length + ' = ' + variable)
      set.push(variable + ' = ' + literal(value))
      restore.push(variable + ' = $saved' + restore.length)
    }
    return '& { ' + [cd, ...save, 'try { ' + [...set, invoke].join('; ') +
      ' } finally { ' + restore.reverse().join('; ') + ' }'].join('; ') + ' }'
  }
  if (shell === 'cmd') {
    const literal = (value) => {
      if (/["%!]/.test(value)) throw Error('Use PowerShell for project commands containing ", % or !.')
      return '"' + value + '"'
    }
    const invoke = run.map(literal).join(' ')
    const cd = 'cd /d ' + literal(cwd) + ' && '
    if (!env.length) return cd + invoke
    // A child cmd keeps assignments local. Escape its outer quotes and separators.
    const set = env.map(([k, v]) => 'set ' + literal(k + '=' + v))
    return cd + 'cmd.exe /d /v:off /s /c ^"' + [...set, invoke].join('^&^&') + '^"'
  }
  if (!['sh', 'bash', 'zsh', 'posix'].includes(shell))
    throw Error('Project commands are unavailable for this shell.')
  return ['cd', quote(cwd), '&&',
    ...(env.length ? ['env', ...env.map(([k, v]) => quote(k + '=' + v))] : []),
    ...run.map(quote),
  ].join(' ')
}
// Null without a cmux.json; throws for one that is not valid JSON.
function load(dir) {
  let text
  try {
    text = fs.readFileSync(path.join(dir, 'cmux.json'), 'utf8')
  } catch {
    return null
  }
  const config = JSON.parse(strip(text))
  const env = Object.entries(config.env && typeof config.env === 'object' ? config.env : {})
    .filter(([, value]) => typeof value === 'string')
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
  return (Array.isArray(config.commands) ? config.commands : [])
    .filter(
      (c) =>
        typeof c?.id === 'string' &&
        typeof c.label === 'string' &&
        Array.isArray(c.run) &&
        c.run.length > 0 &&
        c.run.every((arg) => typeof arg === 'string'),
    )
    .map((c) => ({
      id: c.id,
      label: c.label,
      run: c.run,
      confirm: c.confirm === true,
      target: targets.includes(c.target) ? c.target : 'focused_pane',
      cwd: typeof c.cwd === 'string' ? path.resolve(dir, c.cwd) : dir,
      env,
    }))
}
module.exports = { load, strip, shellLine }
