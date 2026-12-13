// SPDX-License-Identifier: GPL-3.0-or-later
// Read-only Team preflight. Never run an agent, hook command or shell.
const fs = require('node:fs/promises')
const path = require('node:path')
const { execFile } = require('node:child_process')
const events = require('./dist/hook-events.json')
const win = process.platform === 'win32'
const array = (x) => (Array.isArray(x) ? x : [])
async function executable(env, command, python = false) {
  const suffixes = win ? (python ? ['.exe'] : ['.exe', '.cmd', '.bat', '.ps1', '.com']) : ['']
  const dirs = new Set((env.PATH || env.Path || '').split(path.delimiter))
  for (let dir of dirs) {
    if (win) dir = dir.replace(/^"(.*)"$/, '$1')
    if (!path.isAbsolute(dir) || (win && /[\\/]Microsoft[\\/]WindowsApps[\\/]?$/i.test(dir)))
      continue
    for (const suffix of suffixes) {
      const candidate = path.join(dir, command + suffix)
      try {
        const st = await fs.stat(candidate)
        if (!st.isFile() || (!win && !(st.mode & 0o111))) continue
        const file = await fs.open(candidate, 'r')
        try {
          const { buffer, bytesRead } = await file.read(Buffer.alloc(512))
          if (!buffer.subarray(0, bytesRead).includes('flowmux agent wrapper shim'))
            return candidate
        } finally {
          await file.close()
        }
      } catch {
        /* inaccessible PATH entry */
      }
    }
  }
}
async function pythonReady(env) {
  for (const name of win ? ['python3', 'python'] : ['python3']) {
    const bin = await executable(env, name, true)
    if (!bin) continue
    const ok = await new Promise((resolve) =>
      execFile(
        bin,
        ['-I', '-S', '-c', 'import sys; sys.exit(sys.version_info < (3, 9))'],
        { windowsHide: true, timeout: 3000, maxBuffer: 1024, env, cwd: path.dirname(bin) },
        (error) => resolve(!error),
      ),
    )
    if (ok) return true
  }
  return false
}
async function read(dir, file) {
  if (!path.isAbsolute(dir)) throw Error('Expected an absolute configuration directory')
  const target = path.join(dir, file)
  try {
    const st = await fs.stat(target)
    if (!st.isFile() || st.size > 2 * 1024 * 1024)
      throw Error('Expected a settings file up to 2 MiB')
    let doc
    try {
      doc = JSON.parse((await fs.readFile(target, 'utf8')).replace(/^\uFEFF/, ''))
    } catch {
      throw Error('Cannot read ' + file + ' as JSON')
    }
    if (!doc || typeof doc !== 'object' || Array.isArray(doc)) throw Error('Invalid ' + file)
    return doc
  } catch (e) {
    if (e.code !== 'ENOENT') throw e
    return {}
  }
}
function registration(row, agent, action, timeout) {
  const cmd = row?.command
  if (
    win &&
    typeof cmd === 'string' &&
    cmd.endsWith('flowmuxctl.exe" hooks ' + agent + ' ' + action)
  )
    return row.type === 'command' && row.timeout === timeout && !row.async
  return (
    row?.type === 'command' &&
    row.timeout === timeout &&
    typeof cmd === 'string' &&
    cmd.includes('flowmux-hook') &&
    cmd.includes(' hooks ' + agent + ' ' + action + ' ') &&
    cmd.includes('${FLOWMUX_PANE_ID:+--pane=$FLOWMUX_PANE_ID}') &&
    cmd.includes('${FLOWMUX_SURFACE_ID:+--surface=$FLOWMUX_SURFACE_ID}') &&
    !(agent === 'codex' && row.async === true)
  )
}
async function hooks(agent, dir) {
  if (agent === 'agy') {
    if ((await read(dir, 'config.json')).plugins?.flowmux?.enabled === false)
      throw Error('Antigravity flowmux plugin is explicitly disabled')
    const plugin = path.join(dir, 'plugins', 'flowmux')
    if ((await read(plugin, 'plugin.json')).name !== 'flowmux') return false
    const h = (await read(plugin, 'hooks.json')).flowmux
    return [
      ['SessionStart', 'session-start'],
      ['PreInvocation', 'turn-start'],
      ['PostToolUse', 'running'],
      ['Stop', 'stop'],
    ].every(([name, action]) => {
      const items = array(h?.[name])
      const hook = items[0]
      return (
        items.length === 1 &&
        registration(
          name === 'PostToolUse' ? hook?.matcher === '*' && hook.hooks?.[0] : hook,
          'antigravity',
          action,
          10,
        )
      )
    })
  }
  const root = await read(dir, agent === 'codex' ? 'hooks.json' : 'settings.json')
  if (root.disableAllHooks === true || root.hooksConfig?.enabled === false)
    throw Error('Hooks are explicitly disabled')
  return events[agent].every(({ name, action, matcher, timeout }) => {
    const owned = array(root.hooks?.[name]).flatMap((group) =>
      array(group?.hooks)
        .filter(
          (h) =>
            typeof h?.command === 'string' &&
            (h.command.includes('flowmux-hook') ||
              (win && h.command.includes('flowmuxctl.exe" hooks '))),
        )
        .map((h) => ({ matcher: group.matcher, h })),
    )
    return (
      owned.length === 1 &&
      owned[0].matcher === matcher &&
      registration(owned[0].h, agent, action, timeout)
    )
  })
}
async function diagnose(home, env, roots) {
  const python = await pythonReady(env)
  const rows = [
    ['Claude Code', 'claude', roots.get('Claude Code')],
    ['Codex', 'codex', env.CODEX_HOME || path.join(home, '.codex')],
    ['Gemini CLI', 'gemini', roots.get('Gemini CLI')],
    ['Antigravity CLI (agy)', 'agy', roots.get('Antigravity CLI (agy)')],
  ]
  return Object.fromEntries(
    await Promise.all(
      rows.map(async ([label, agent, dir]) => {
        const details = [
          python ? 'Python 3.9+ found' : 'Python 3.9+ required',
          (await executable(env, agent))
            ? agent + ' found'
            : 'Install ' + agent + ' or add it to PATH',
        ]
        try {
          details.push(
            (await hooks(agent, dir))
              ? 'Flowmux lifecycle entries found · Trust and loading not checked'
              : agent === 'gemini' || agent === 'agy'
                ? 'Lifecycle hooks need setup: flowmux hooks setup --agent ' +
                  (agent === 'agy' ? 'antigravity' : agent)
                : 'Lifecycle hooks need setup',
          )
        } catch (e) {
          details.push('Check lifecycle hooks: ' + e.message)
        }
        details.push('Sign-in not checked')
        if (agent === 'gemini' || agent === 'agy') details.push('Team lead and worker supported')
        return [label, details.join(' · ')]
      }),
    ),
  )
}
module.exports = { diagnose, executable }
