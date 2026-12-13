// SPDX-License-Identifier: GPL-3.0-or-later
// Offline migration. Never change the source profile, launch an agent or
// transplant a GTK daemon's process IDs, live bindings or executable settings.
const fs = require('node:fs')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { execFileSync } = require('node:child_process')
const { save, savedBrowserUrl } = require('../profile.cjs')
const { restore } = require('../scrollback.cjs')
const limit = 8 * 1024 * 1024
const uuid = /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/
function json(file) {
  if (fs.statSync(file).size > 64 * 1024 * 1024) throw Error('GTK snapshot too large')
  return JSON.parse(fs.readFileSync(file, 'utf8'))
}
function transcript(db, chat) {
  const rows = [],
    parts = new Map()
  const query = db.prepare(
    'SELECT payload FROM chat_records WHERE chat_id=? ORDER BY rowid DESC LIMIT 2000',
  )
  let bytes = 0
  const records = []
  for (const { payload } of query.iterate(chat)) {
    bytes += Buffer.byteLength(payload)
    if (bytes > 512 * 1024) break
    records.push(JSON.parse(payload))
  }
  for (const r of records.reverse()) {
    if (r.type === 'begin') {
      if (!r.steer) parts.clear()
      rows.push({ own: true, body: r.prompt, automatic: !!r.own, steered: !!r.steer })
    } else if (r.type === 'text' && r.kind === 'answer' && !r.parent) {
      if (!parts.has(r.id)) {
        const row = { body: '' }
        parts.set(r.id, row)
        rows.push(row)
      }
      const row = parts.get(r.id)
      row.body = (r.append ? row.body : '') + r.text
    }
  }
  return rows.slice(-200)
}
function migrate(stateFile, destination, agentDir) {
  const state = json(stateFile)
  if (state.schema_version !== 5 || !state.workspaces?.length)
    throw Error('Expected a saved GTK v5 workspace')
  if (fs.existsSync(destination)) throw Error('Choose a new profile directory')
  const spaces = [],
    ssh = {},
    sessions = {},
    history = {},
    messages = {},
    warnings = []
  const file = path.join(path.dirname(stateFile), 'chat-history.sqlite3')
  const db = fs.existsSync(file)
    ? new (require('node:sqlite').DatabaseSync)(file, { readOnly: true })
    : null
  const agents = {}
  function remember(provider, sessionId, cwd, surface, updated) {
    if (!uuid.test(sessionId) || sessionId === '00000000-0000-0000-0000-000000000000')
      throw Error('Invalid native session ID')
    if (sessions[sessionId]) throw Error('Ambiguous GTK session ' + sessionId)
    sessions[sessionId] = { provider, sessionId, cwd, surface, updated }
  }
  function visit(p, cwd, dest) {
    if (p.kind === 'split') {
      const focus = visit(p.first, cwd, dest)
      visit(p.second, cwd, dest)
      return focus
    }
    if (p.content.type !== 'tabs') throw Error('Open and save legacy panes with GTK first')
    for (const tab of p.content.surfaces) {
      const { kind, id, scrollback } = tab
      delete tab.agent_binding
      delete tab.shell_binding
      delete tab.scrollback
      if (kind.type === 'ssh_terminal') {
        if (!dest || kind.tmux_session || kind.cwd) throw Error('Expected a simple SSH destination')
        ssh[id] = dest
        tab.kind = { type: 'terminal', cwd }
      } else if (kind.type === 'terminal') {
        if (dest) throw Error('Ambiguous local shell in SSH workspace')
        delete kind.shell
        const plain =
          typeof scrollback === 'string'
            ? scrollback
            : scrollback?.format === 'plain_text'
              ? scrollback.content
              : ''
        if (plain) history[id] = restore(plain)
        for (const [provider, index] of Object.entries(agents)) {
          const record = index[id]
          if (record)
            remember(provider, record.session_id || record, kind.cwd || cwd, undefined, Date.now())
        }
      } else if (kind.type === 'browser') {
        kind.initial_url = savedBrowserUrl(kind.initial_url)
        if (!tab.title_locked) tab.title = 'Browser'
      } else if (kind.type === 'chat') {
        const provider = kind.agent.toLowerCase()
        if (!['claude', 'codex'].includes(provider))
          throw Error('Unsupported GTK chat: ' + provider)
        kind.agent = provider
        const key = kind.history_id || id
        const row = db
          ?.prepare('SELECT agent, cwd, native_id, modified FROM chats WHERE id=?')
          .get(key)
        if (row?.native_id) {
          if (row.agent.toLowerCase() !== provider || Buffer.from(row.cwd).toString() !== kind.cwd)
            throw Error('Chat provider or working directory changed')
          remember(provider, row.native_id, kind.cwd, id, row.modified)
          messages[row.native_id] = transcript(db, key)
        } else warnings.push('No resumable native ID for chat ' + id)
      }
    }
    return p.id
  }
  try {
    if (agentDir) {
      if (!fs.statSync(agentDir).isDirectory()) throw Error('Expected agent-sessions directory')
      for (const provider of ['codex', 'claude']) {
        const name = path.join(agentDir, provider + '.json')
        if (fs.existsSync(name)) agents[provider] = json(name)
      }
    }
    db?.exec('BEGIN')
    const order = new Map((state.workspace_order || []).map((id, i) => [id, i]))
    state.workspaces.sort((a, b) => (order.get(a.id) ?? Infinity) - (order.get(b.id) ?? Infinity))
    for (const w of state.workspaces) {
      const team = w.location.type === 'team'
      const config = w.location.config
      let dest
      if (w.location.type === 'ssh') {
        const t = config.target
        if (
          (t.port && t.port !== 22) ||
          t.identity_file ||
          t.config_file ||
          config.forwards?.length ||
          config.tmux ||
          config.cwd
        )
          throw Error('Use an SSH alias without forwarded ports, tmux or remote cwd for ' + w.name)
        dest = (t.user ? t.user + '@' : '') + t.host
      }
      const cwd = dest ? process.cwd() : w.location.root_dir
      if (!path.isAbsolute(cwd) || !fs.statSync(cwd).isDirectory())
        throw Error('Missing GTK root: ' + cwd)
      if (!w.surfaces.length) throw Error('Empty GTK workspace')
      for (const [index, s] of w.surfaces.entries()) {
        const root = s.root_pane
        const focus = visit(root, cwd, dest)
        spaces.push({
          id: index ? randomUUID() : w.id,
          name: w.custom_title || w.name,
          cwd,
          team,
          color: w.color || '#79aff2',
          root,
          focus,
        })
      }
    }
  } finally {
    db?.close()
  }
  const current = spaces.some((w) => w.id === state.active_workspace)
    ? state.active_workspace
    : spaces[0].id
  if (Object.keys(sessions).length > 100) throw Error('Too many sessions for a desktop profile')
  const data = { layout: { spaces, current, ssh }, sessions, 'chat-history': messages, history }
  const binary = require('../transport.cjs').binary()
  if (!binary) throw Error('Build flowmux-desktop-host first')
  fs.mkdirSync(destination, { mode: 0o700 })
  try {
    for (const [key, value] of Object.entries(data)) {
      if (Buffer.byteLength(JSON.stringify(value)) > limit) throw Error('Too large: ' + key)
      save(path.join(destination, key + '.json'), value)
    }
    execFileSync(binary, ['--check-layout', path.join(destination, 'layout.json')], {
      timeout: 10000,
    })
  } catch (error) {
    for (const key of Object.keys(data))
      fs.rmSync(path.join(destination, key + '.json'), { force: true })
    fs.rmdirSync(destination)
    throw error
  }
  return { workspaces: spaces.length, sessions: Object.keys(sessions).length, warnings }
}
module.exports = { migrate }
if (require.main === module) {
  if (![4, 5].includes(process.argv.length))
    throw Error('Usage: node tools/import-gtk.cjs STATE_JSON NEW_PROFILE [AGENT_SESSIONS_DIR]')
  console.log(migrate(...process.argv.slice(2)))
}
