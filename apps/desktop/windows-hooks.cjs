// SPDX-License-Identifier: GPL-3.0-or-later
// Windows lacks the Unix installer. Build all plugin edits before writing
// anything, and leave user-owned scripts and disabled plugins alone.
const fs = require('node:fs/promises')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { windowsCommand, windowsRegistration } = require('./hook-command.cjs')
const templates = require('./dist/provider-hooks.json')
const json = (value) => JSON.stringify(value, null, 2) + '\n'
async function read(file) {
  const stat = await fs.lstat(file).catch((error) => {
    if (error.code !== 'ENOENT') throw error
  })
  if (!stat) return
  if (!stat.isFile() || stat.size > 2 * 1024 * 1024)
    throw Error('Invalid or linked hook file: ' + file)
  return fs.readFile(file, 'utf8')
}
function object(source) {
  const doc = JSON.parse((source ?? '{}').replace(/^\uFEFF/, ''))
  if (!doc || typeof doc !== 'object' || Array.isArray(doc)) throw Error('Invalid plugin settings')
  return doc
}
function clineScript(cli, action) {
  // Cline 3 discovers .cjs hooks and starts Node for them. Hook inputs may
  // be large. Inherit stdin and report Cline's non-cancelling response.
  return [
    '// flowmux-hook cline v3 (Windows)',
    "const { spawnSync } = require('node:child_process')",
    'spawnSync(' +
      JSON.stringify(cli) +
      ", ['hooks', 'cline', " +
      JSON.stringify(action) +
      "], { windowsHide: true, timeout: 5000, stdio: ['inherit', 'ignore', 'ignore'] })",
    'console.log(\'{"cancel":false}\')',
    '',
  ].join('\n')
}
async function plan(agent, dir, cli) {
  const changes = []
  async function add(name, body, marker) {
    const file = path.join(dir, name)
    const original = await read(file)
    if (original !== undefined && marker && !original.includes(marker))
      throw Error('An unmanaged hook already exists: ' + name)
    const updated = typeof body === 'function' ? body(original) : body
    if (original !== updated) changes.push({ file, original, updated })
  }
  if (agent === 'cline') {
    for (const { name, action } of templates.cline)
      await add(name + '.cjs', clineScript(cli, action), '// flowmux-hook cline v3 (Windows)')
  } else if (agent === 'opencode') {
    await add(
      'plugins/flowmux-session.js',
      templates.server.replace('{bin_literal}', () => JSON.stringify(cli)),
      '// flowmux-opencode-session-plugin',
    )
    await add('flowmux-session-tui.js', templates.tui, '// flowmux-opencode-tui-plugin')
    await add('tui.json', (original) => {
      const doc = object(original)
      if (!Object.hasOwn(doc, 'plugin')) doc.plugin = []
      if (!Array.isArray(doc.plugin)) throw Error('Invalid OpenCode TUI plugin list')
      const spec = './flowmux-session-tui.js'
      if (doc.plugin.some((p) => (Array.isArray(p) ? p[0] : p) === spec)) return original
      doc.plugin.push(spec)
      return json(doc)
    })
  } else if (agent === 'antigravity') {
    const config = object(await read(path.resolve(dir, '../../config.json')))
    if (config.plugins?.flowmux?.enabled === false) throw Error('Antigravity plugin is disabled')
    const command = (action) => ({
      type: 'command',
      command: windowsCommand(cli, agent, action),
      timeout: 10,
    })
    await add('plugin.json', (original) => {
      if (original !== undefined && object(original).name !== 'flowmux')
        throw Error('Unmanaged Antigravity plugin')
      return original ?? json({ name: 'flowmux' })
    })
    await add('hooks.json', (original) => {
      const doc = object(original)
      if (!Object.hasOwn(doc, 'flowmux')) doc.flowmux = {}
      const group = doc.flowmux
      if (!group || typeof group !== 'object' || Array.isArray(group))
        throw Error('Invalid Antigravity hook group')
      for (const [event, action] of Object.entries({
        SessionStart: 'session-start',
        PreInvocation: 'turn-start',
        PostToolUse: 'running',
        Stop: 'stop',
      })) {
        const tool = event === 'PostToolUse'
        if (!Object.hasOwn(group, event)) {
          group[event] = [tool ? { matcher: '*', hooks: [command(action)] } : command(action)]
          continue
        }
        const entries = group[event]
        const handlers = tool ? entries?.[0]?.hooks : entries
        const old = handlers?.[0]
        if (
          !Array.isArray(entries) ||
          entries.length !== 1 ||
          !Array.isArray(handlers) ||
          handlers.length !== 1 ||
          windowsRegistration(old?.command)?.[2] !== 'antigravity' ||
          (tool && entries[0].matcher !== '*')
        )
          throw Error('Unmanaged Antigravity hooks')
        Object.assign(old, command(action))
      }
      return json(doc)
    })
  } else throw Error('Unsupported Windows hook provider')
  return changes
}

async function writeChanges(changes) {
  const backups = []
  for (const { file, original, updated } of changes) {
    await fs.mkdir(path.dirname(file), { recursive: true, mode: 0o700 })
    const tmp = file + '.' + randomUUID()
    await fs.writeFile(tmp, updated, { flag: 'wx', mode: 0o600 })
    try {
      if (original === undefined) await fs.copyFile(tmp, file, fs.constants.COPYFILE_EXCL)
      else {
        if ((await read(file)) !== original) throw Error('Hook settings changed')
        const backup = file + '.flowmux-backup-' + randomUUID()
        await fs.writeFile(backup, original, { flag: 'wx', mode: 0o600 })
        backups.push(backup)
        await fs.rename(tmp, file)
      }
    } finally {
      await fs.rm(tmp, { force: true })
    }
  }
  return { backups, skipped: false }
}
module.exports = { plan, writeChanges }

// Inspect only known registrations. Removing an owned file preserves an exact
// backup. A user-edited plugin is left in place for manual review.
async function inspectHooks({ slug, dir, files }, cli, remove) {
  let present = false
  let current = false
  const changes = []
  if (['claude', 'codex', 'gemini'].includes(slug)) {
    const file = path.join(dir, files[0])
    const original = await read(file)
    const doc = object(original)
    const events = require('./dist/hook-events.json')[slug]
    if (!remove) {
      const disabled =
        slug === 'codex' &&
        require('./team-check.cjs').codexHooksDisabled(
          await require('./team-check.cjs').config(dir),
        )
      const expected = require('./hook-setup.cjs').windowsHooks(structuredClone(doc), slug, cli)
      current = !disabled && JSON.stringify(expected) === JSON.stringify(doc)
    }
    for (const { name } of events) {
      const groups = doc.hooks?.[name]
      if (!Array.isArray(groups)) continue
      doc.hooks[name] = groups.filter((g) => {
        if (!Array.isArray(g?.hooks)) return true
        const kept = g.hooks.filter((h) => windowsRegistration(h?.command)?.[2] !== slug)
        if (kept.length === g.hooks.length) return true
        present = true
        g.hooks = kept
        return kept.length > 0
      })
      if (!doc.hooks[name].length) delete doc.hooks[name]
    }
    if (remove && present) changes.push({ file, original, updated: json(doc) })
  } else {
    const expected = await plan(slug, dir, cli)
    current = expected.length === 0
    const paths =
      slug === 'cline'
        ? templates.cline.map(({ name }) => name + '.cjs')
        : slug === 'opencode'
          ? ['plugins/flowmux-session.js', 'flowmux-session-tui.js', 'tui.json']
          : ['hooks.json', 'plugin.json']
    for (const name of paths) {
      const file = path.join(dir, name)
      const original = await read(file)
      if (original === undefined) continue
      if (name === 'tui.json') {
        const doc = object(original)
        if (!doc.plugin?.includes('./flowmux-session-tui.js')) continue
        doc.plugin = doc.plugin.filter((p) => p !== './flowmux-session-tui.js')
        changes.push({ file, original, updated: json(doc) })
      } else {
        if (
          remove &&
          (expected.some((change) => change.file === file) ||
            (name === 'plugin.json' && original !== json({ name: 'flowmux' })))
        )
          throw Error('Review edited Flowmux plugin before removal: ' + name)
        if (name === 'hooks.json') {
          const doc = object(original)
          const keys = Object.keys(doc.flowmux || {})
          if (keys.length !== 4 || Object.keys(doc).length !== 1)
            throw Error('Unexpected Antigravity hooks')
        }
        changes.push({ file, original })
      }
      present = true
    }
  }
  if (remove) {
    const backups = []
    for (const change of changes) {
      if (change.updated !== undefined) backups.push(...(await writeChanges([change])).backups)
      else {
        if ((await read(change.file)) !== change.original)
          throw Error('Plugin changed during removal')
        const backup = change.file + '.flowmux-backup-' + randomUUID()
        await fs.rename(change.file, backup)
        backups.push(backup)
      }
    }
    return { present, ok: true, status: present ? 'Removed' : 'Missing', backups }
  }
  return { present, ok: current, status: current ? 'Up to date' : present ? 'Update' : 'Missing' }
}
module.exports.inspectHooks = inspectHooks
