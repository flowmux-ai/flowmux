// SPDX-License-Identifier: GPL-3.0-or-later
// Offline migration. Never change the source profile, launch an agent or
// transplant a GTK daemon's process IDs, live bindings or executable settings.
const fs = require('node:fs')
const path = require('node:path')
const os = require('node:os')
const { pathToFileURL } = require('node:url')
const { randomUUID } = require('node:crypto')
const { execFileSync } = require('node:child_process')
const { restore, historyBudget, historyTail } = require('../scrollback.cjs')
const { save, savedBrowserUrl, sessionKey } = require('../profile.cjs')
const { importAssets } = require('./import-assets.cjs')
const { receipt, savedReceipt, appendReceipt } = require('../receipts.cjs')
const limit = 8 * 1024 * 1024
const uuid = /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/
const providers = ['codex', 'claude', 'opencode', 'gemini', 'cline', 'antigravity']
function providerKey(agent) {
  const name = agent.toLowerCase()
  if (name === 'antigravity' || name === 'agy') return 'agy'
  if (!providers.includes(name)) throw Error('Unsupported GTK chat: ' + name)
  return name
}
function validSession(provider, id) {
  if (typeof id !== 'string' || Object.hasOwn(Object.prototype, id)) return false
  if (provider === 'opencode') return /^ses_[A-Za-z0-9_]{1,124}$/.test(id)
  if (provider === 'cline') return require('../cline.cjs').validSession(id)
  return uuid.test(id) && id !== '00000000-0000-0000-0000-000000000000'
}
function localPath(value, label, directory) {
  if (
    typeof value !== 'string' ||
    !path.isAbsolute(value) ||
    /[\x00-\x1f\x7f-\x9f]/.test(value) ||
    (process.platform === 'win32' && !/^[a-z]:[\\/]/i.test(value))
  )
    throw Error('Invalid ' + label + ' path')
  const stat = fs.statSync(value, { throwIfNoEntry: false })
  if (!(directory ? stat?.isDirectory() : stat?.isFile()))
    throw Error('Missing ' + label + ' path: ' + value)
  return value
}
function storage(provider, context, warnings) {
  const allowed = {
    gemini: ['HOME', 'GEMINI_CLI_HOME'],
    cline: ['HOME', 'CLINE_DIR', 'CLINE_DATA_DIR', 'CLINE_DB_DATA_DIR', 'CLINE_SESSION_DATA_DIR'],
  }[provider]
  const { environment, arguments: args } = context
  if (
    !allowed ||
    !environment ||
    typeof environment !== 'object' ||
    Array.isArray(environment) ||
    !Array.isArray(args) ||
    args.length > 4 ||
    args.length % 2
  )
    throw Error('Invalid agent storage')
  for (const [key, value] of Object.entries(environment)) {
    if (!allowed.includes(key)) throw Error('Unexpected storage variable')
    localPath(value, 'agent storage', true)
  }
  const seen = new Set()
  for (let i = 0; i < args.length; i += 2) {
    const flag = args[i]
    const key = flag === '--config' ? 'CLINE_DIR' : 'CLINE_DATA_DIR'
    if (
      provider !== 'cline' ||
      !['--config', '--data-dir'].includes(flag) ||
      seen.has(flag) ||
      args[i + 1] !== environment[key]
    )
      throw Error('Invalid agent storage argument')
    seen.add(flag)
  }
  warnings.push(provider + ' storage: ' + JSON.stringify(environment))
  return { environment, arguments: args }
}
function json(file) {
  if (fs.statSync(file).size > 64 * 1024 * 1024) throw Error('GTK snapshot too large')
  return JSON.parse(fs.readFileSync(file, 'utf8'))
}
// Opening a WAL database read-only can still create -shm and -wal files.
// Immutable makes a checkpointed offline database side-effect free, but
// ignores outstanding WAL records. Replay those on a private copy only.
function historySnapshot(file) {
  function inspect(name) {
    const stat = fs.lstatSync(name, { throwIfNoEntry: false })
    if (stat && !stat.isFile()) throw Error('Expected a regular database file: ' + name)
    return stat
  }
  if (!inspect(file)) return {}
  if (inspect(file + '-journal')?.size) throw Error('Finish GTK database recovery before import')
  const { DatabaseSync } = require('node:sqlite')
  if (!inspect(file + '-wal')?.size) {
    const url = pathToFileURL(file)
    url.searchParams.set('immutable', '1')
    return { db: new DatabaseSync(url.href, { readOnly: true }) }
  }
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-import-history-'))
  const copy = path.join(dir, 'history.sqlite3')
  const cleanup = () => {
    for (const suffix of ['-shm', '-wal', '']) fs.rmSync(copy + suffix, { force: true })
    fs.rmdirSync(dir)
  }
  try {
    for (const suffix of ['', '-wal'])
      fs.copyFileSync(
        file + suffix,
        copy + suffix,
        fs.constants.COPYFILE_EXCL | fs.constants.COPYFILE_FICLONE,
      )
    return { db: new DatabaseSync(copy, { readOnly: true }), cleanup }
  } catch (e) {
    cleanup()
    throw e
  }
}
function transcript(db, chat) {
  const rows = [],
    parts = new Map()
  const query = db.prepare('SELECT payload FROM chat_records WHERE chat_id=? ORDER BY rowid')
  let bytes = 0
  let turn
  const pending = new Map()
  function finish(status, elapsed) {
    if (turn && status === 'Completed' && Number.isSafeInteger(elapsed) && elapsed >= 0)
      rows.at(-1).stats = { elapsed }
    if (turn && ['Failed', 'Disconnected', 'Interrupted', 'Stopped'].includes(status)) {
      rows.at(-1).outcome = status
      elapsed ??= 0
      if (Number.isSafeInteger(elapsed) && elapsed >= 0) rows.at(-1).outcomeSeconds = elapsed
    }
    // No live provider is attached to an offline snapshot. Unresolved
    // cards retain their default "Request closed" receipt, just like GTK.
    pending.clear()
    turn = undefined
  }
  for (const { payload } of query.iterate(chat)) {
    bytes += Buffer.byteLength(payload)
    if (bytes > 128 * 1024 * 1024) throw Error('GTK chat exceeds 128 MiB: ' + chat)
    const r = JSON.parse(payload)
    if (r.type === 'begin') {
      if (!r.steer) {
        finish('Interrupted')
        parts.clear()
      }
      if (r.images != null && (!Array.isArray(r.images) || r.images.length > 4))
        throw Error('Invalid GTK image list')
      rows.push({
        own: true,
        body: r.prompt,
        automatic: !!r.own,
        steered: !!r.steer,
        ...(r.images?.length ? { files: r.images } : {}),
      })
      if (!r.steer) turn = rows.at(-1)
    } else if (r.type === 'prompt' && turn && typeof r.id === 'string') {
      const card = savedReceipt(receipt(r))
      const owner = rows.at(-1)
      ;(owner.receipts ??= []).push(card)
      pending.set(r.id, { prompt: r, card })
    } else if (r.type === 'resolved' && pending.has(r.id) && typeof r.label === 'string') {
      const { prompt, card } = pending.get(r.id)
      pending.delete(r.id)
      const index = prompt.automatic_choice
      const automatic =
        Number.isSafeInteger(index) &&
        Array.isArray(prompt.choices) &&
        prompt.choices[index] === r.label
      Object.assign(card, savedReceipt(receipt(prompt, r.label, r.answers, automatic)))
    } else if (turn && r.type === 'work' && typeof r.id === 'string') {
      const work = (turn.work ??= [])
      const index = work.findIndex((w) => w.id === r.id)
      const entry = {
        id: r.id, parent: typeof r.parent === 'string' ? r.parent : undefined,
        title: String(r.title || 'Tool'), detail: String(r.detail || ''),
        kind: r.agent ? 'agent' : r.changes?.length ? 'file change' : r.check ? 'command' : 'tool call',
        running: false, failed: !!r.failed,
        ...(r.running ? { interrupted: 'Incomplete' } : {}),
      }
      if (r.agent) entry.detail += [r.agent.prompt, r.agent.report].filter(Boolean).map(t => '\n' + t).join('')
      if (Array.isArray(r.changes)) entry.changes = r.changes.filter(c =>
        typeof c?.path === 'string' && typeof c.diff === 'string')
      if (index < 0) work.push(entry)
      else work[index] = entry
    } else if (r.type === 'finished') {
      if (turn && Array.isArray(r.verifications) && r.verifications.length)
        turn.verifications = r.verifications.map(v => ({
          command: String(v.command || ''), output: String(v.output || ''),
          elapsed_ms: Number(v.elapsed_ms), exit_code: v.exit_code,
        }))
      finish(r.status, r.elapsed)
      if (r.spent && rows.at(-1)?.stats)
        rows.at(-1).stats.usage = { input_tokens: r.spent.input, output_tokens: r.spent.output, cost: r.spent.cost }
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
  // Node 23 can finalize a statement that is unreachable mid-iteration.
  void query.sourceSQL
  finish('Interrupted')
  const recent = rows
  // Apply the same display limit as live turns once the final answer
  // sizes are known. A late answer can be longer than its question.
  for (const row of recent) {
    if (!row.receipts) continue
    const cards = row.receipts
    delete row.receipts
    for (const card of cards.slice(-32)) appendReceipt(row, card)
  }
  return recent
}
function convertScrollback(binary, styled, history) {
  // Convert a few terminals per call; each GTK snapshot can hold 256 KiB.
  const entries = [...styled]
  for (let start = 0; start < entries.length; start += 8) {
    const batch = entries.slice(start, start + 8)
    const lines = batch.map(([, html]) => JSON.stringify(html)).join('\n') + '\n'
    const output = execFileSync(binary, ['--import-scrollback'], {
      input: lines,
      encoding: 'utf8',
      windowsHide: true,
      timeout: 15000,
      maxBuffer: limit,
    })
      .trimEnd()
      .split('\n')
    if (output.length !== batch.length) throw Error('Incomplete VTE conversion')
    batch.forEach(([id], i) => {
      // GTK emits a reset and then a new set of rendition attributes. Use
      // desktop's reset-prefixed form, never arbitrary terminal instructions.
      const text = JSON.parse(output[i])
        .replaceAll('\x1b[0m\x1b[', '\x1b[0;')
        .replaceAll('\n', '\r\n')
      if (text) history[id] = { version: 2, text: restore({ version: 2, text }) }
    })
  }
}
// Keep the newest lines within the budget the desktop applies to its own
// snapshots: 256 KiB per terminal and 8 MiB in total.
function budget(history) {
  const entries = Object.entries(history)
  const allocate = historyBudget(entries.length)
  const length = (value) => (value.text ?? value).length
  let size = 0,
    trimmed = 0
  for (const [id, value] of entries.sort((a, b) => length(a[1]) - length(b[1]))) {
    const text = typeof value === 'string' ? value : value.text
    const lines = text.split('\n')
    const tail = historyTail(lines.length, (i) => lines[i], allocate(size), '\n')
    size = tail.size
    if (!tail.trimmed) continue
    trimmed++
    history[id] = typeof value === 'string' ? tail.text : { ...value, text: tail.text }
  }
  return trimmed
}
function migrate(stateFile, destination, agentDir, checkOnly = false, confirm) {
  const ensureNew = () => {
    if (fs.lstatSync(destination, { throwIfNoEntry: false }))
      throw Error('Choose a new profile directory')
  }
  ensureNew()
  // Publish only a complete, host-validated profile. An interrupted copy
  // leaves a private sibling and never blocks a retry at the chosen path.
  const staging = fs.mkdtempSync(path.join(path.dirname(destination), '.flowmux-import-'))
  try {
    const report = buildProfile(stateFile, staging, agentDir)
    if (checkOnly || (confirm && !confirm(report))) {
      fs.rmSync(staging, { recursive: true })
      return checkOnly ? report : null
    }
    ensureNew()
    fs.renameSync(staging, destination)
    return report
  } catch (error) {
    fs.rmSync(staging, { recursive: true, force: true })
    throw error
  }
}
function buildProfile(stateFile, destination, agentDir) {
  // Parse a private snapshot. This also preserves the full original GTK
  // scrollback before conversion and the bounded live history discard rows.
  const stat = fs.lstatSync(stateFile)
  if (!stat.isFile()) throw Error('Expected a regular GTK state file')
  if (stat.size > 64 * 1024 * 1024) throw Error('GTK snapshot too large')
  const backup = path.join(destination, 'gtk-backup')
  fs.mkdirSync(backup, { mode: 0o700 })
  const snapshot = path.join(backup, 'state.json')
  fs.copyFileSync(stateFile, snapshot, fs.constants.COPYFILE_EXCL)
  fs.chmodSync(snapshot, 0o600)
  const after = fs.lstatSync(stateFile)
  if (after.size !== stat.size || after.mtimeMs !== stat.mtimeMs || after.ino !== stat.ino)
    throw Error('GTK state changed. Quit GTK and try again.')
  const state = json(snapshot)
  if (state.schema_version !== 5 || !state.workspaces?.length)
    throw Error('Expected a saved GTK v5 workspace')
  const spaces = [],
    ssh = {},
    ports = {},
    forwardIds = new Set(),
    sessions = {},
    history = {},
    styled = new Map(),
    messages = {},
    warnings = []
  const source = path.dirname(stateFile)
  const assets = importAssets(source, destination, warnings)
  const file = path.join(source, 'chat-history.sqlite3')
  const { db, cleanup } = historySnapshot(file)
  const agents = {}
  function remember(provider, sessionId, cwd, surface, updated) {
    if (!validSession(provider, sessionId)) throw Error('Invalid native session ID')
    const key = sessionKey(sessions, provider, sessionId)
    const previous = sessions[key]
    if (previous) {
      warnings.push('More than one GTK tab uses the ' + provider + ' session ' + sessionId)
      // Only a chat has messages to keep, so it takes the session from a terminal.
      if (previous.surface || !surface) return
    }
    sessions[key] = {
      provider,
      sessionId,
      cwd,
      updated,
      ...(surface ? { surface } : { terminal: true }),
    }
    return key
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
      if (kind.type === 'terminal' || kind.type === 'ssh_terminal') {
        const plain =
          typeof scrollback === 'string'
            ? scrollback
            : scrollback?.format === 'plain_text'
              ? scrollback.content
              : ''
        if (plain) history[id] = restore(plain)
        else if (scrollback?.format === 'vte_html' && scrollback.content)
          styled.set(id, scrollback.content)
      }
      if (kind.type === 'ssh_terminal') {
        if (!dest) throw Error('Missing SSH destination')
        const tmux = kind.tmux_session != null
        const gtk = kind.tmux_session === 'flowmux-' + id.replaceAll('-', '')
        if (tmux && !gtk && kind.tmux_session !== 'flowmux-' + id)
          throw Error('Unexpected GTK tmux session for ' + id)
        ssh[id] = {
          ...dest,
          cwd: kind.cwd ?? dest.cwd,
          tmux,
          ...(gtk && { gtk_tmux: true }),
        }
        tab.kind = { type: 'terminal', cwd }
      } else if (kind.type === 'terminal') {
        if (dest) throw Error('Ambiguous local shell in SSH workspace')
        delete kind.shell
        for (const [provider, index] of Object.entries(agents)) {
          const record = index[id]
          if (!record) continue
          const session = record.session_id || record
          const key = remember(provider, session, kind.cwd || cwd, undefined, Date.now())
          if (key && record.context != null)
            sessions[key].context = storage(provider, record.context, warnings)
        }
      } else if (kind.type === 'editor') {
        assets.editor(id, kind)
      } else if (kind.type === 'browser') {
        kind.initial_url = savedBrowserUrl(kind.initial_url)
        if (!tab.title_locked) tab.title = 'Browser'
      } else if (kind.type === 'chat') {
        const provider = providerKey(kind.agent)
        kind.agent = provider
        const key = kind.history_id || id
        const row = db
          ?.prepare('SELECT agent, cwd, native_id, modified FROM chats WHERE id=?')
          .get(key)
        if (row?.native_id) {
          if (providerKey(row.agent) !== provider || Buffer.from(row.cwd).toString() !== kind.cwd)
            throw Error('Chat provider or working directory changed')
          const saved = remember(provider, row.native_id, kind.cwd, id, row.modified)
          if (saved) messages[saved] = transcript(db, key)
        } else warnings.push('No resumable native ID for chat ' + id)
      }
    }
    return p.id
  }
  let current
  try {
    if (agentDir) {
      if (!fs.statSync(agentDir).isDirectory()) throw Error('Expected agent-sessions directory')
      for (const provider of providers) {
        const name = path.join(agentDir, provider + '.json')
        if (fs.existsSync(name)) agents[providerKey(provider)] = json(name)
      }
    }
    db?.exec('BEGIN')
    // Owned GTK saves clear the top-level selection and append the last window.
    const active = state.active_workspace ??
      state.windows?.findLast((w) => w.workspace_order?.length)?.active_workspace
    const order = new Map((state.workspace_order || []).map((id, i) => [id, i]))
    state.workspaces.sort((a, b) => (order.get(a.id) ?? Infinity) - (order.get(b.id) ?? Infinity))
    for (const w of state.workspaces) {
      const team = w.location.type === 'team'
      const config = w.location.config
      let dest
      if (w.location.type === 'ssh') {
        const t = config.target
        dest = {
          host: (t.user ? t.user + '@' : '') + t.host,
          port: t.port,
          cwd: config.cwd,
          tmux: config.tmux ?? false,
        }
        for (const [key, label] of [
          ['identity_file', 'SSH identity'],
          ['config_file', 'SSH config'],
        ]) {
          if (t[key] == null) continue
          dest[key] = localPath(t[key], label, false)
          warnings.push(label + ' for ' + dest.host + ': ' + dest[key])
        }
        if (dest.config_file)
          warnings.push(
            'Review this file before reconnecting. OpenSSH config can run local commands.',
          )
      }
      const cwd = dest ? process.cwd() : w.location.root_dir
      if (!path.isAbsolute(cwd)) throw Error('Invalid GTK root: ' + cwd)
      // The host opens terminals elsewhere until a deleted or unmounted folder is back.
      if (!fs.statSync(cwd, { throwIfNoEntry: false })?.isDirectory())
        warnings.push('Missing folder for workspace ' + (w.custom_title || w.name) + ': ' + cwd)
      if (!w.surfaces.length) throw Error('Empty GTK workspace')
      for (const [index, s] of w.surfaces.entries()) {
        const root = s.root_pane
        const focus = visit(root, cwd, dest)
        // The workspace ID selects a local OpenSSH control socket. Never
        // share that socket with another import of this same snapshot.
        const id = index || dest ? randomUUID() : w.id
        if (!index && w.id === active) current = id
        if (!index && dest && config.forwards?.length) {
          ports[id] = config.forwards.map(({ id, local_port, remote_port, https = false }) => {
            if (!uuid.test(id) || forwardIds.has(id)) throw Error('Invalid SSH forward ID')
            forwardIds.add(id)
            const spec = { id, local_port: local_port ?? null, remote_port, https }
            require('../ssh-ports.cjs').validate(spec)
            return spec
          })
          warnings.push(
            ports[id].length + ' SSH forwards will start after you reconnect to ' + dest.host,
          )
        }
        spaces.push({
          id,
          name: w.custom_title || w.name,
          name_locked: !!w.custom_title,
          cwd,
          ssh: dest,
          team,
          color: w.color || '#79aff2',
          root,
          focus,
        })
      }
    }
  } finally {
    try {
      db?.close()
    } finally {
      cleanup?.()
    }
  }
  current ??= spaces[0].id
  const data = { layout: { spaces, current, ssh }, sessions, 'chat-history': messages, history }
  if (forwardIds.size) data['ssh-ports'] = ports
  const binary = require('../transport.cjs').binary()
  if (!binary) throw Error('Build flowmux-desktop-host first')
  convertScrollback(binary, styled, history)
  const trimmed = budget(history)
  if (trimmed) warnings.push('Kept only the newest output of ' + trimmed + ' terminals')
  const copied = assets.copy(messages)
  require('../transcript-store.cjs').append(destination, messages)
  // The JSON snapshot is only for older desktop builds.
  let remaining = 4 * 1024 * 1024
  for (const [id, rows] of Object.entries(messages)) {
    const tail = []
    for (const row of rows.slice(-200).reverse()) {
      const size = Buffer.byteLength(JSON.stringify(row)) + 1
      if (size > remaining) break
      remaining -= size
      tail.push(row)
    }
    messages[id] = tail.reverse()
  }
  for (const [key, value] of Object.entries(data)) {
    if (Buffer.byteLength(JSON.stringify(value)) > limit) throw Error('Too large: ' + key)
    save(path.join(destination, key + '.json'), value)
  }
  try {
    execFileSync(binary, ['--check-layout', path.join(destination, 'layout.json')], {
      timeout: 10000,
      stdio: ['ignore', 'ignore', 'pipe'],
    })
  } catch (e) {
    throw Error(String(e.stderr || e.message).trim())
  }
  return {
    workspaces: spaces.length,
    sessions: Object.keys(sessions).length,
    ...copied,
    warnings,
  }
}
module.exports = { migrate, providerKey, validSession, localPath }
if (require.main === module && !require('node:worker_threads').isMainThread) {
  const { workerData, parentPort } = require('node:worker_threads')
  parentPort.postMessage(migrate(workerData.file, workerData.ready, workerData.agents))
} else if (require.main === module) {
  const args = process.argv.slice(2)
  const checkOnly = args[0] === '--check'
  if (checkOnly) args.shift()
  if (![2, 3].includes(args.length))
    throw Error(
      'Usage: node tools/import-gtk.cjs [--check] STATE_JSON NEW_PROFILE [AGENT_SESSIONS_DIR]',
    )
  console.log(migrate(args[0], args[1], args[2], checkOnly))
}
