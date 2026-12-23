// SPDX-License-Identifier: GPL-3.0-or-later
// Offline export into a new directory. Never write to an active GTK profile.
const fs = require('node:fs')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { execFileSync } = require('node:child_process')
const { save, savedBrowserUrl, sessionKey } = require('../profile.cjs')
const { restore } = require('../scrollback.cjs')
const { importAssets } = require('./import-assets.cjs')

const { providerKey, validSession, localPath } = require('./import-gtk.cjs')

function sshLocation(connection, forwards) {
  const options = typeof connection === 'string' ? { host: connection } : connection
  const { host, port, identity_file, config_file, cwd, tmux } = options
  const at = host.indexOf('@')
  const target = { host: host.slice(at + 1) }
  if (target.host.startsWith('[') && target.host.endsWith(']'))
    target.host = target.host.slice(1, -1)
  if (at >= 0) target.user = host.slice(0, at)
  if (port != null) target.port = port
  if (identity_file != null) target.identity_file = localPath(identity_file, 'SSH identity', false)
  if (config_file != null) target.config_file = localPath(config_file, 'SSH config', false)
  const rules = forwards.map(({ id, local_port, remote_port, https }) => {
    const rule = { id, local_port: local_port ?? null, remote_port, https: !!https }
    require('../ssh-ports.cjs').validate(rule)
    return rule
  })
  return { type: 'ssh', config: { target, cwd, tmux: !!tmux, forwards: rules } }
}

// GTK reads these rows in rowid order. Rebuild visible turns only. No executable
// tool requests, queued input, automatic choices or account settings cross over.
function writeChats(stage, sessions, messages, open, warnings) {
  const { DatabaseSync } = require('node:sqlite')
  const db = new DatabaseSync(path.join(stage, 'chat-history.sqlite3'))
  try {
    db.exec(`CREATE TABLE chats(id TEXT PRIMARY KEY, agent TEXT NOT NULL, cwd BLOB NOT NULL,
      title TEXT NOT NULL, modified INTEGER NOT NULL, native_id TEXT, settings TEXT, usage TEXT);
      CREATE TABLE chat_records(chat_id TEXT NOT NULL REFERENCES chats(id), payload TEXT NOT NULL);
      BEGIN`)
    const insert = db.prepare(
      'INSERT INTO chats(id,agent,cwd,title,modified,native_id) VALUES(?,?,?,?,?,?)',
    )
    const record = db.prepare('INSERT INTO chat_records VALUES(?,?)')
    const used = new Set()
    for (const [key, session] of Object.entries(sessions)) {
      if (session.terminal) continue
      const { provider, cwd, surface, updated, sessionId: native } = session
      const tab = open.get(surface)
      if (
        !validSession(provider, native) ||
        sessionKey(sessions, provider, native) !== key ||
        !path.isAbsolute(cwd)
      )
        throw Error('Invalid chat session')
      if (tab && (used.has(surface) || providerKey(tab.agent) !== provider || tab.cwd !== cwd))
        throw Error('Mismatched chat session')
      const id = tab ? surface : randomUUID()
      used.add(id)
      const rows = Object.hasOwn(messages, key) ? messages[key] : []
      const agent = {
        codex: 'Codex',
        claude: 'Claude',
        gemini: 'Gemini',
        agy: 'Antigravity',
        cline: 'Cline',
        opencode: 'OpenCode',
      }[providerKey(provider)]
      const title = session.title || rows.find((row) => row.own)?.body || agent
      insert.run(
        id,
        agent,
        Buffer.from(cwd),
        title.split('\n')[0].slice(0, 100),
        Number.isSafeInteger(updated) ? updated : 0,
        native,
      )
      const add = (payload) => record.run(id, JSON.stringify(payload))
      let last
      function finish() {
        if (!last) return
        const status = ['Stopped', 'Interrupted', 'Disconnected', 'Failed'].includes(last.outcome)
          ? last.outcome
          : last.own
            ? 'Interrupted'
            : 'Completed'
        const elapsed = status === 'Completed' ? last.stats?.elapsed : last.outcomeSeconds
        add({
          type: 'finished',
          status,
          elapsed: Number.isSafeInteger(elapsed) && elapsed >= 0 ? elapsed : 0,
        })
      }
      for (const [index, row] of rows.entries()) {
        if (typeof row.body !== 'string') throw Error('Invalid transcript')
        if (row.own) {
          const steer = !!(last && row.steered)
          if (!steer) finish()
          add({
            type: 'begin',
            prompt: row.body,
            images: row.files || [],
            steer,
            own: !!row.automatic,
          })
        } else {
          if (!last) add({ type: 'begin', prompt: 'Earlier messages unavailable', own: true })
          add({
            type: 'text',
            kind: 'answer',
            id: 'imported:' + index,
            text: row.body,
            append: false,
          })
        }
        last = row
      }
      finish()
    }
    db.exec('COMMIT')
    if (Object.keys(messages).some((key) => !Object.hasOwn(sessions, key)))
      warnings.push('Unbound transcripts are available only in desktop-transcripts.json.')
  } finally {
    db.close()
  }
}

function exportGtk(source, destination) {
  function load(key, required = false) {
    const file = path.join(source, key + '.json')
    const stat = fs.lstatSync(file, { throwIfNoEntry: false })
    if (!stat && !required) return {}
    if (!stat?.isFile() || stat.size > 8 * 1024 * 1024) throw Error('Invalid profile file: ' + key)
    return JSON.parse(fs.readFileSync(file, 'utf8'))
  }
  function checkTarget() {
    if (fs.lstatSync(destination, { throwIfNoEntry: false }))
      throw Error('Choose a new GTK export directory')
  }
  checkTarget()
  const layout = load('layout', true)
  if (!layout.spaces?.length) throw Error('No workspaces to export')
  const stage = fs.mkdtempSync(path.join(path.dirname(destination), '.flowmux-export-'))
  try {
    const check = path.join(stage, 'layout.json')
    save(check, layout)
    execFileSync(require('../transport.cjs').binary(), ['--check-layout', check], {
      timeout: 10000,
    })
    fs.unlinkSync(check)
    const history = load('history')
    const messages = require('../transcript-store.cjs').exportAll(source, load('chat-history'))
    const warnings = []
    const ports = load('ssh-ports')
    const open = new Map()
    const assets = importAssets(source, stage, warnings)
    let terminals = 0
    function visit(pane, remote) {
      if (pane.kind === 'split') {
        visit(pane.first, remote)
        visit(pane.second, remote)
        return
      }
      for (const tab of pane.content.surfaces) {
        const { kind, id } = tab
        delete tab.agent_binding
        delete tab.shell_binding
        delete tab.scrollback
        if (kind.type === 'terminal') {
          delete kind.shell
          const connection = layout.ssh?.[id]
          if (!!connection !== !!remote) throw Error('Mismatched SSH workspace')
          if (connection) {
            const suffix = connection.gtk_tmux ? id.replaceAll('-', '') : id
            tab.kind = {
              type: 'ssh_terminal',
              cwd: connection.cwd ?? remote.cwd ?? null,
              tmux_session: connection.tmux ? 'flowmux-' + suffix : null,
            }
          }
          const plain = restore(history[id]).replace(/\x1b\[[\d;:]*m/g, '')
          if (plain) {
            const bytes = Buffer.from(plain)
            let start = Math.max(0, bytes.length - 256 * 1024)
            if (start) warnings.push('Kept newest 256 KiB of terminal ' + id)
            while ((bytes[start] & 192) === 128) start++
            tab.scrollback = bytes.toString('utf8', start)
            terminals++
          }
        } else if (kind.type === 'editor') assets.editor(id, kind)
        else if (kind.type === 'browser') {
          kind.initial_url = savedBrowserUrl(kind.initial_url)
          if (!tab.title_locked) tab.title = 'Browser'
        } else if (kind.type === 'chat') {
          open.set(id, kind)
          delete kind.history_id
          if (kind.agent === 'agy') kind.agent = 'antigravity'
        } else throw Error('Unsupported GTK tab type')
      }
    }
    const workspaces = layout.spaces.map(({ id, name, name_locked, cwd, team, color, root, ssh }) => {
      const location = ssh
        ? sshLocation(ssh, ports[id] || [])
        : { type: team ? 'team' : 'local', root_dir: cwd }
      if (ssh)
        warnings.push(
          'Review SSH configuration and port forwards before reconnecting to ' +
            location.config.target.host,
        )
      visit(root, ssh)
      return {
        id,
        name,
        custom_title: name_locked ? name : null,
        color,
        location,
        surfaces: [
          {
            id: randomUUID(),
            title: 'main',
            kind: ssh
              ? { type: 'ssh_terminal', cwd: location.config.cwd, tmux_session: null }
              : { type: 'terminal', cwd },
            root_pane: root,
          },
        ],
      }
    })
    const copied = assets.copy(messages)
    const sessions = load('sessions')
    if (Object.keys(sessions).length) writeChats(stage, sessions, messages, open, warnings)
    const chats = Object.keys(messages).length
    if (chats) {
      const archive = Object.fromEntries(
        Object.entries(messages).map(([id, rows]) => [
          id,
          rows.map(({ own, body, files }) => ({ own, body, files })),
        ]),
      )
      save(path.join(stage, 'desktop-transcripts.json'), archive)
    }
    save(path.join(stage, 'state.json'), {
      schema_version: 5,
      workspaces,
      active_workspace: layout.current,
      workspace_order: workspaces.map((s) => s.id),
      last_saved: new Date().toISOString(),
    })
    checkTarget()
    fs.renameSync(stage, destination)
    return { workspaces: workspaces.length, terminals, chats, ...copied, warnings }
  } catch (err) {
    fs.rmSync(stage, { recursive: true, force: true })
    throw err
  }
}

module.exports = { exportGtk }
if (require.main === module) {
  if (process.argv.length !== 4) throw Error('Expected OFFLINE_DESKTOP_PROFILE NEW_DIRECTORY')
  console.log(exportGtk(...process.argv.slice(2).map((p) => path.resolve(p))))
}
