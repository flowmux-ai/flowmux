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
      // GTK's custom_command_shell_line, typed into the target terminal.
      line: [
        'cd',
        quote(typeof c.cwd === 'string' ? path.resolve(dir, c.cwd) : dir),
        '&&',
        ...(env.length ? ['env', ...env.map(([k, v]) => quote(k + '=' + v))] : []),
        ...c.run.map(quote),
      ].join(' '),
    }))
}
module.exports = { load, strip }
