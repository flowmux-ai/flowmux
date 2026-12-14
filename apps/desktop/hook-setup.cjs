// SPDX-License-Identifier: GPL-3.0-or-later
// Installation is an explicit user action. Provider trust is always read-only.
const fs = require('node:fs/promises')
const path = require('node:path')
const { spawn, execFile } = require('node:child_process')
const { randomUUID } = require('node:crypto')
const events = require('./dist/hook-events.json')
const win = process.platform === 'win32'

function windowsHooks(doc, agent, cli) {
  if (doc.disableAllHooks === true || doc.hooksConfig?.enabled === false)
    throw Error('Hooks are disabled')
  const hooks = (doc.hooks ||= {})
  if (typeof hooks !== 'object' || Array.isArray(hooks)) throw Error('Invalid hook settings')
  if (/["%$\x60!\r\n]/.test(cli)) throw Error('Unsupported CLI path')
  const owned = (h) => /flowmux-hook|flowmuxctl\.exe" hooks /i.test(h?.command)
  for (const { name, matcher, timeout, action } of events[agent]) {
    const groups = (hooks[name] ??= [])
    if (!Array.isArray(groups) || groups.some((g) => !Array.isArray(g?.hooks)))
      throw Error('Invalid hook group')
    const command = '"' + cli.replaceAll('\\', '/') + '" hooks ' + agent + ' ' + action
    const handler = { type: 'command', command, timeout }
    // Refresh the first owned handler in place and drop the rest, as
    // upsert_flowmux_hook_entry does: a moved CLI path replaces the old
    // entry, and Codex keys hook trust by array position.
    // ponytail: unknown handler fields are not carried over as GTK does.
    let placed = false
    hooks[name] = groups.filter((g) => {
      const mine = g.hooks.filter(owned).length
      if (!mine) return true
      if (!placed && g.matcher !== matcher && mine === g.hooks.length) {
        g.matcher = matcher
        g.hooks = [handler]
        return (placed = true)
      }
      g.hooks = g.hooks.flatMap((h) =>
        !owned(h) ? [h] : !placed && g.matcher === matcher ? ((placed = true), [handler]) : [],
      )
      return g.hooks.length > 0
    })
    if (!placed) hooks[name].push({ matcher, hooks: [handler] })
  }
  return doc
}
// `files` lists user-edited settings below `dir` that setup may rewrite. Each
// existing one is backed up first; backups of unchanged files are removed.
// For Claude, Codex and Gemini the first file is the JSON lifecycle table.
async function install(agent, dir, home, env, cli, files) {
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
  for (const entry of saved)
    if (entry.original !== undefined) {
      entry.backup = entry.file + '.flowmux-backup-' + randomUUID()
      await fs.writeFile(entry.backup, entry.original, { flag: 'wx', mode: 0o600 })
    }
  let output = ''
  if (win) {
    const { file, original } = table
    const updated = windowsHooks(doc, agent, cli)
    const tmp = file + '.' + randomUUID()
    await fs.writeFile(tmp, JSON.stringify(updated, null, 2) + '\n', { flag: 'wx', mode: 0o600 })
    try {
      if (original !== undefined && (await fs.readFile(file, 'utf8')) !== original)
        throw Error('Hook settings changed')
      if (original !== undefined) await fs.rename(tmp, file)
      else await fs.copyFile(tmp, file, fs.constants.COPYFILE_EXCL)
    } finally {
      await fs.rm(tmp, { force: true })
    }
  } else {
    // Use the same trust-preserving updater as GTK.
    const run = require('node:util').promisify(execFile)
    output = (
      await run(cli, ['hooks', 'setup', '--agent', agent], {
        cwd: home,
        env: { ...env, HOME: home },
        windowsHide: true,
        timeout: 10000,
        maxBuffer: 65536,
      })
    ).stdout
  }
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
  const ok = events.codex.filter(({ name, action }) =>
    hooks.some(
      (h) =>
        h.eventName?.toLowerCase() === name.toLowerCase() &&
        h.enabled &&
        h.trustStatus === 'trusted' &&
        typeof h.command === 'string' &&
        (h.command.includes('flowmux-hook') || h.command.includes('flowmuxctl.exe" hooks ')) &&
        (h.command + ' ').includes(' hooks codex ' + action + ' '),
    ),
  ).length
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
    const child = spawn('codex', ['app-server'], {
      cwd: dir,
      env,
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'ignore'],
    })
    const timer = setTimeout(() => stop(Error('Codex hook check timed out')), 10000)
    let finished = false,
      buffer = ''
    function stop(error, result) {
      if (finished) return
      finished = true
      clearTimeout(timer)
      child.stdin.end()
      child.kill()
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
          if (message.id === 1 && message.result) {
            send({ method: 'initialized', params: {} })
            send({ id: 2, method: 'hooks/list', params: { cwds: [dir] } })
          } else if (message.id === 2) {
            stop(null, trust(message.result?.data?.[0]?.hooks))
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
