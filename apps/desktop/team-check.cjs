// SPDX-License-Identifier: GPL-3.0-or-later
// Read-only Team preflight. Never run an agent, hook command or shell.
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { execFile } = require('node:child_process')
const events = require('./dist/hook-events.json')
const { windowsRegistration, owned } = require('./hook-command.cjs')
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
// Desktop launchers often omit the interactive shell's Node installation.
async function agentExecutable(env, name) {
  const bin = await executable(env, name)
  if (bin || win) return bin
  const home = env.HOME || os.homedir()
  const dirs = [path.join(home, '.local/bin')]
  for (const [root, suffix] of [
    ['.nvm/versions/node', 'bin'],
    ['.local/share/fnm/node-versions', 'installation/bin'],
  ]) {
    const base = path.join(home, root)
    const versions = (await fs.readdir(base).catch(() => []))
      .filter((v) => /^v\d+\.\d+\.\d+$/.test(v))
      .sort((a, b) => b.localeCompare(a, 'en', { numeric: true }))
    for (const version of versions) {
      const PATH = path.join(base, version, suffix)
      const cli = await executable({ PATH }, name)
      if (cli && (await executable({ PATH }, 'node'))) return cli
    }
  }
  const shims = ['.volta/bin', '.asdf/shims', '.local/share/mise/shims', '.local/share/pnpm', '.bun/bin']
  dirs.push(...shims.map((dir) => path.join(home, dir)))
  if (home === os.homedir()) dirs.push('/opt/homebrew/bin', '/usr/local/bin')
  return executable({ PATH: dirs.join(path.delimiter) }, name)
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
// Codex refuses user hooks when config.toml sets these, as hook_install.rs checks.
// shortcut: only hook feature booleans are inspected, use a TOML parser if this starts editing config.
function codexHooksDisabled(toml) {
  let table = ''
  for (const raw of toml.split('\n')) {
    const line = raw
      .trim()
      .replace(/("(?:[^"\\]|\\.)*"|'[^']*')(?=\s*[.=\]])/g, (key) => {
        try {
          return key[0] === '"' ? JSON.parse(key) : key.slice(1, -1)
        } catch {
          return key
        }
      })
      .replace(/\s*#.*$/, '')
      .trim()
    if (line.startsWith('[')) {
      table = line.replace(/\s/g, '')
      continue
    }
    if (table === '' && /^features\s*=\s*\{[^}]*\b(codex_)?hooks\s*=\s*false\b/.test(line))
      return true
    const [, key, value] = line.match(/^([\w.\s-]+)\s*=\s*(true|false)$/) || []
    const name =
      (table === '[features]' ? 'features.' : table ? table : '') + key?.replace(/\s/g, '')
    if (name === 'allow_managed_hooks_only' && value === 'true') return true
    if (['features.hooks', 'features.codex_hooks'].includes(name) && value === 'false') return true
  }
  return false
}
// A direct absolute hook executable must still exist, as in
// codex_direct_executable_available. Names resolved through PATH and the
// Flatpak launcher are accepted by shape only.
function runnable(cmd, agent, action) {
  const at = cmd.lastIndexOf(' hooks ' + agent + ' ' + action)
  if (at < 0) return true
  const prefix = cmd.slice(0, at).trim()
  if (/^flatpak run --command=flowmuxctl \S+$/.test(prefix)) return true
  const quoted = prefix.match(/^'(.*)'$/s)?.[1]
  let file = win ? prefix.match(/^"([^"]+)"$/)?.[1] : undefined
  if (quoted !== undefined && !quoted.replaceAll("'\\''", '').includes("'"))
    file = quoted.replaceAll("'\\''", "'")
  else if (/^[\w/.:=-]+$/.test(prefix)) file = prefix
  if (file === undefined) return false
  if (!path.isAbsolute(file)) return !/[\\/]/.test(file)
  try {
    const st = require('node:fs').statSync(file)
    return st.isFile() && (win || !!(st.mode & 0o111))
  } catch {
    return false
  }
}
async function config(dir) {
  const file = path.join(dir, 'config.toml')
  try {
    if ((await fs.stat(file)).size > 2 * 1024 * 1024) throw Error('config.toml exceeds 2 MiB')
    return await fs.readFile(file, 'utf8')
  } catch (e) {
    if (e.code !== 'ENOENT') throw e
    return ''
  }
}
function registration(row, agent, action, timeout) {
  const cmd = row?.command
  const windows = win && windowsRegistration(cmd)
  if (row?.enabled === false) return false
  if (agent === 'codex' && typeof cmd === 'string' && !runnable(cmd, agent, action)) return false
  if (windows?.[2] === agent && windows?.[3] === action)
    return (
      row.type === 'command' &&
      row.timeout === timeout &&
      !row.async &&
      runnable(cmd, agent, action)
    )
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
  if (agent === 'codex' && codexHooksDisabled(await config(dir)))
    throw Error('Codex user hooks are explicitly disabled in config.toml')
  const root = await read(dir, agent === 'codex' ? 'hooks.json' : 'settings.json')
  if (root.disableAllHooks === true || root.hooksConfig?.enabled === false)
    throw Error('Hooks are explicitly disabled')
  return events[agent].every(({ name, action, matcher, timeout }) => {
    const installed = array(root.hooks?.[name]).flatMap((group) =>
      array(group?.hooks)
        .filter(owned)
        .map((h) => ({ matcher: group.matcher, h })),
    )
    return (
      installed.length === 1 &&
      installed[0].matcher === matcher &&
      registration(installed[0].h, agent, action, timeout)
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
          (await agentExecutable({ ...env, HOME: home }, agent))
            ? agent + ' found'
            : 'Install ' + agent + ' or add it to PATH',
        ]
        try {
          details.push(
            (await hooks(agent, dir))
              ? 'Flowmux lifecycle entries found · Trust and loading not checked'
              : !win && (agent === 'gemini' || agent === 'agy')
                ? 'Lifecycle hooks need setup: flowmux hooks setup --agent ' +
                  (agent === 'agy' ? 'antigravity' : agent)
                : 'Lifecycle hooks need setup',
          )
        } catch (e) {
          details.push('Check lifecycle hooks: ' + e.message)
        }
        details.push('Sign-in not checked')
        if (agent === 'codex')
          details.push('Verify Codex hooks, then review /hooks in Codex if needed')
        if (agent === 'gemini' || agent === 'agy') details.push('Team lead and worker supported')
        return [label, details.join(' · ')]
      }),
    ),
  )
}
module.exports = { diagnose, executable, agentExecutable, codexHooksDisabled, config }
