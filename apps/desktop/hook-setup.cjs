// SPDX-License-Identifier: GPL-3.0-or-later
// Installation is an explicit user action. Provider trust is always read-only.
const fs = require('node:fs/promises')
const path = require('node:path')
const { spawn, execFile } = require('node:child_process')
const { randomUUID } = require('node:crypto')
const events = require('./dist/hook-events.json')
const { windowsCommand, owned } = require('./hook-command.cjs')
const win = process.platform === 'win32'

function windowsHooks(doc, agent, cli) {
  if (!events[agent]) throw Error('Unsupported hook provider')
  if (!doc || typeof doc !== 'object' || Array.isArray(doc)) throw Error('Invalid hook settings')
  if (doc.disableAllHooks === true || doc.hooksConfig?.enabled === false)
    throw Error('Hooks are disabled')
  if (!Object.hasOwn(doc, 'hooks')) doc.hooks = {}
  const hooks = doc.hooks
  if (!hooks || typeof hooks !== 'object' || Array.isArray(hooks))
    throw Error('Invalid hook settings')
  for (const { name, matcher, timeout, action } of events[agent]) {
    if (!Object.hasOwn(hooks, name)) hooks[name] = []
    const groups = hooks[name]
    if (!Array.isArray(groups) || groups.some((g) => !Array.isArray(g?.hooks)))
      throw Error('Invalid hook group')
    const command = windowsCommand(cli, agent, action)
    const handler = { type: 'command', command, timeout }
    const extensions = Object.create(null)
    for (const g of groups) {
      for (const h of g.hooks.filter(owned))
        for (const [key, value] of Object.entries(h))
          if (
            ![
              'type',
              'if',
              'command',
              'commandWindows',
              'command_windows',
              'args',
              'timeout',
              'async',
              'asyncRewake',
              'shell',
              'statusMessage',
              'once',
              'additionalContextLimit',
            ].includes(key) &&
            !Object.hasOwn(handler, key)
          )
            Object.defineProperty(handler, key, { value, enumerable: true })
      if (g.hooks.length && g.hooks.every(owned))
        for (const [key, value] of Object.entries(g))
          if (!['matcher', 'hooks'].includes(key) && !Object.hasOwn(extensions, key))
            extensions[key] = value
    }
    // Refresh the first owned handler in place and drop the rest, as
    // upsert_flowmux_hook_entry does: a moved CLI path replaces the old
    // entry, and Codex keys hook trust by array position.
    let placed = false
    hooks[name] = groups.filter((g) => {
      const mine = g.hooks.filter(owned).length
      if (!mine) return true
      if (!placed && g.matcher !== matcher && mine === g.hooks.length) {
        Object.assign(g, { ...extensions, ...g })
        g.matcher = matcher
        g.hooks = [handler]
        return (placed = true)
      }
      if (!placed && g.matcher === matcher) Object.assign(g, { ...extensions, ...g })
      g.hooks = g.hooks.flatMap((h) =>
        !owned(h) ? [h] : !placed && g.matcher === matcher ? ((placed = true), [handler]) : [],
      )
      return g.hooks.length > 0
    })
    if (!placed) hooks[name].push({ ...extensions, matcher, hooks: [handler] })
  }
  return doc
}
// `files` lists user-edited settings below `dir` that setup may rewrite. Each
// existing one is backed up first; backups of unchanged files are removed.
// For Claude, Codex and Gemini the first file is the JSON lifecycle table.
async function install(agent, dir, home, env, cli, files) {
  if (win && !Object.hasOwn(events, agent)) {
    const plugins = require('./windows-hooks.cjs')
    if (!(await fs.stat(cli)).isFile()) throw Error('Build the Flowmux CLI first')
    const root =
      agent === 'antigravity'
        ? path.resolve(dir, '../..')
        : agent === 'cline'
          ? path.dirname(dir)
          : dir
    const present = await fs.stat(root).catch((error) => {
      if (error.code !== 'ENOENT') throw error
    })
    if (
      !present &&
      !(await require('./team-check.cjs').executable(env, agent === 'antigravity' ? 'agy' : agent))
    )
      return { backups: [], skipped: true }
    return plugins.writeChanges(await plugins.plan(agent, dir, cli))
  }
  if (win && agent === 'gemini') {
    const settings = await fs.stat(path.join(dir, 'settings.json')).catch((e) => {
      if (e.code !== 'ENOENT') throw e
    })
    if (!settings && !(await require('./team-check.cjs').executable(env, 'gemini')))
      return { backups: [], skipped: true }
  }
  const saved = []
  for (const name of files) {
    const file = path.join(dir, name)
    const stat = await fs.lstat(file).catch((e) => {
      if (e.code !== 'ENOENT') throw e
    })
    if (stat && (!stat.isFile() || stat.size > 2 * 1024 * 1024))
      throw Error('Invalid or linked hook settings')
    saved.push({ file, original: stat ? await fs.readFile(file, 'utf8') : undefined })
  }
  const table = ['claude', 'codex', 'gemini'].includes(agent) ? saved[0] : null
  const doc = table && JSON.parse((table.original ?? '{}').replace(/^\uFEFF/, ''))
  if (table && (!doc || Array.isArray(doc) || typeof doc !== 'object'))
    throw Error('Invalid hook settings')
  if (doc?.disableAllHooks === true || doc?.hooksConfig?.enabled === false)
    throw Error('Hooks are disabled')
  const { codexHooksDisabled, config } = require('./team-check.cjs')
  if (agent === 'codex' && codexHooksDisabled(await config(dir)))
    throw Error('Codex user hooks are explicitly disabled in config.toml')
  if (!(await fs.stat(cli)).isFile()) throw Error('Build the Flowmux CLI first')
  if (win) {
    const updated = JSON.stringify(windowsHooks(doc, agent, cli), null, 2) + '\n'
    return require('./windows-hooks.cjs').writeChanges(
      table.original === updated ? [] : [{ ...table, updated }],
    )
  }
  for (const entry of saved)
    if (entry.original !== undefined) {
      entry.backup = entry.file + '.flowmux-backup-' + randomUUID()
      await fs.writeFile(entry.backup, entry.original, { flag: 'wx', mode: 0o600 })
    }
  // Use the same trust-preserving updater as GTK.
  const run = require('node:util').promisify(execFile)
  const output = (
    await run(cli, ['hooks', 'setup', '--agent', agent], {
      cwd: home,
      env: { ...env, HOME: home },
      windowsHide: true,
      timeout: 10000,
      maxBuffer: 65536,
    })
  ).stdout
  const backups = []
  for (const { file, original, backup } of saved) {
    if (!backup) continue
    if ((await fs.readFile(file, 'utf8').catch(() => null)) === original) await fs.rm(backup)
    else backups.push(backup)
  }
  // The CLI skips a provider whose home or command is missing, as in GTK.
  return { backups, skipped: /^\S+\s+skipped\b/m.test(output) }
}
function trust(hooks) {
  if (!Array.isArray(hooks)) throw Error('Codex did not report hooks')
  const ok = events.codex.filter(({ name, action }) => {
    const rows = hooks.filter((h) => h?.eventName?.toLowerCase() === name.toLowerCase() && owned(h))
    return (
      rows.length === 1 &&
      rows[0].enabled === true &&
      rows[0].trustStatus === 'trusted' &&
      (rows[0].command + ' ').includes(' hooks codex ' + action + ' ')
    )
  }).length
  return (
    'Codex · ' +
    ok +
    '/' +
    events.codex.length +
    ' Flowmux events trusted and enabled' +
    (ok === events.codex.length ? '' : ' · Review /hooks in Codex')
  )
}
function verify(env, dir) {
  return new Promise((resolve, reject) => {
    const { program, killChild } = require('./chat.cjs')
    const bin = program('codex', win, env)
    if (bin.shell && /["%!\x00-\x1f]/.test(bin.file)) throw Error('Unsupported Codex command path')
    const child = spawn(bin.shell ? '"' + bin.file + '"' : bin.file, ['app-server'], {
      cwd: dir,
      env,
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'ignore'],
      ...(bin.shell ? { shell: true } : {}),
    })
    const timer = setTimeout(() => stop(Error('Codex hook check timed out')), 10000)
    let finished = false,
      buffer = ''
    function stop(error, result) {
      if (finished) return
      finished = true
      clearTimeout(timer)
      child.stdin.end()
      killChild(child, bin.shell)
      if (error) reject(error)
      else resolve(result)
    }
    child.on('error', stop)
    child.stdin.on('error', stop)
    child.on('exit', () => stop(Error('Codex closed before reporting hooks')))
    const send = (packet) => child.stdin.write(JSON.stringify(packet) + '\n')
    child.stdout.setEncoding('utf8')
    child.stdout.on('data', (chunk) => {
      buffer += chunk
      if (buffer.length > 2 * 1024 * 1024) return stop(Error('Codex hook response too large'))
      const lines = buffer.split('\n')
      buffer = lines.pop()
      for (const line of lines) {
        if (finished) return
        try {
          const message = JSON.parse(line)
          if ([1, 2].includes(message.id) && message.error)
            return stop(Error('Codex hook check: ' + (message.error.message || 'request failed')))
          if (message.id === 1 && message.result) {
            send({ method: 'initialized', params: {} })
            send({ id: 2, method: 'hooks/list', params: { cwds: [dir] } })
          } else if (message.id === 2) {
            const rows = message.result?.data
            const result = rows?.find((row) => row.cwd === dir) || (rows?.length === 1 && rows[0])
            stop(null, trust(result?.hooks))
          }
        } catch {
          stop(Error('Cannot verify Codex hooks'))
        }
      }
    })
    send({
      id: 1,
      method: 'initialize',
      params: {
        clientInfo: { name: 'flowmux', version: require('./package.json').version },
        capabilities: { experimentalApi: true },
      },
    })
  })
}
module.exports = { install, verify, windowsHooks, trust }
