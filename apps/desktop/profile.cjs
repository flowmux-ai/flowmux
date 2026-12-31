// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
const archive = require('./transcript-store.cjs')
const crypto = require('node:crypto')
const sleepBuf = new Int32Array(new SharedArrayBuffer(4))
// Windows security/AV filter drivers can briefly lock a freshly written temp
// file or destination during atomic replacement, causing transient EPERM/EBUSY.
function renameAtomic(from, to) {
  for (let attempt = 0; ; attempt++) {
    try {
      fs.renameSync(from, to)
      return
    } catch (error) {
      if (
        process.platform !== 'win32' ||
        !['EPERM', 'EBUSY', 'EACCES'].includes(error.code) ||
        attempt >= 8
      )
        throw error
      Atomics.wait(sleepBuf, 0, 0, Math.min(250, 15 * (attempt + 1)))
    }
  }
}
function read(file, fallback = {}, preserve = false) {
  try {
    if (fs.statSync(file).size > 8 * 1024 * 1024) throw Error('Profile file exceeds 8 MiB')
    const value = JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''))
    if (value && typeof value === 'object' && !Array.isArray(value)) return value
    throw Error('Expected a JSON object')
  } catch (error) {
    if (error.code === 'ENOENT') return fallback
    if (preserve === 'strict') throw error
    if (preserve) {
      if (error.code) throw error
      // Only quarantine private profile data, never a GTK source file.
      const backup = file + '.invalid-' + crypto.randomUUID()
      renameAtomic(file, backup)
      console.warn('Preserved invalid desktop state at', backup)
      if (typeof preserve === 'function') preserve(backup)
    } else console.warn('Invalid desktop state', error.message)
  }
  return fallback
}
function save(file, data, replacer) {
  const json = JSON.stringify(data, replacer)
  if (path.basename(file) === 'layout.json' && Buffer.byteLength(json) > 8 * 1024 * 1024)
    throw Error('Layout exceeds 8 MiB. The previous layout was kept.')
  writePrivate(file, json)
}
function writePrivate(file, data) {
  const tmp = file + '.' + crypto.randomUUID()
  try {
    fs.writeFileSync(tmp, data, { mode: 0o600, flag: 'wx' })
    renameAtomic(tmp, file)
  } finally {
    fs.rmSync(tmp, { force: true, maxRetries: 4 })
  }
}
// Reset only controls exposed by General. Keep theme, shortcuts, native-only
// fields and future preferences from an imported options.json intact.
const generalFields = [
  'zoom_percent',
  'font_family',
  'font_size',
  'chat_text_percent',
  'chat_line_height_percent',
  'focus_border_auto',
  'focus_border_color',
  'focus_border_opacity',
  'default_browser_engine',
  'persist_browser_session',
  'auto_resume_agent_sessions',
  'restore_terminal_scrollback',
  'scrollback_lines',
  'process_isolation',
  'child_oom_score_adj',
  'pane_memory_high',
  'pane_memory_max',
  'terminal_wheel_scroll_multiplier',
  'terminal_minimap_enabled',
  'terminal_minimap_width',
  'terminal_minimap_opacity',
  'default_shell',
  'system_notifications_enabled',
  'agent_bar_mode',
  'agent_notification_target',
  'usage_bar_enabled',
  'editor_minimap_enabled',
  'cursor_blink',
  'cursor_blink_interval_ms',
  'chat_auto_allow',
  'chat_auto_allow_agents',
  'desktop_chat_auto_allow_opt_in',
  'agy_cli_auto_allow',
]
function applyChanges(options, changes, resetGeneral) {
  if (resetGeneral) {
    const next = { ...options }
    for (const field of generalFields) delete next[field]
    // Override the legacy localStorage fallback on reopen.
    next.agent_bar_mode = false
    return next
  }
  if (Object.hasOwn(changes, 'chat_auto_allow') && typeof changes.chat_auto_allow !== 'boolean')
    throw Error('Invalid chat auto-allow setting')
  if (Object.hasOwn(changes, 'agy_cli_auto_allow') && typeof changes.agy_cli_auto_allow !== 'boolean')
    throw Error('Invalid agy CLI auto-allow setting')
  // Consecutive clicks can arrive before the renderer receives the previous save.
  if (Object.hasOwn(changes, 'chat_auto_allow_agent')) {
    const { chat_auto_allow_agent, ...rest } = changes
    const { name, checked } = chat_auto_allow_agent || {}
    if (typeof name !== 'string' || typeof checked !== 'boolean')
      throw Error('Invalid chat auto-allow setting')
    const current = options.chat_auto_allow_agents
    const agents = new Set(Array.isArray(current) ? current : [])
    if (checked) agents.add(name)
    else agents.delete(name)
    changes = { ...rest, chat_auto_allow_agents: [...agents] }
  }
  if (Object.hasOwn(changes, 'chat_auto_allow_agents')) {
    const agents = changes.chat_auto_allow_agents
    if (
      !Array.isArray(agents) ||
      !agents.every((name) => typeof name === 'string' && name.length > 0 && name.length <= 128)
    )
      throw Error('Invalid chat agent list')
  }
  const next = { ...options, ...changes }
  if (Object.hasOwn(changes, 'chat_auto_allow'))
    next.desktop_chat_auto_allow_opt_in = changes.chat_auto_allow
  for (const field of ['keybindings', 'theme_overrides']) {
    const edits = changes[field]
    if (!edits || !Object.keys(edits).length) continue
    next[field] = { ...options[field], ...edits }
    for (const [key, value] of Object.entries(edits)) if (value === null) delete next[field][key]
  }
  return next
}
function imageIds(ids) {
  return Array.isArray(ids) && ids.length <= 4 && ids.every(require('./attachments.cjs').valid)
}
function question(turn) {
  const row = { body: turn.prompt, own: true }
  if (turn.switched) row.switched = turn.switched
  if (imageIds(turn.imageIds) && turn.imageIds.length) row.files = turn.imageIds
  if (turn.automatic) row.automatic = true
  if (Number.isSafeInteger(turn.at)) row.at = turn.at
  return row
}
function savedBrowserUrl(value) {
  if (/^flowmux-ssh-preview:\/\/[a-f0-9-]{36}\/$/.test(value)) return value
  try {
    const url = new URL(value)
    if (['http:', 'https:'].includes(url.protocol) && !url.username && !url.password) {
      url.search = ''
      url.hash = ''
      return url.href
    }
  } catch {}
  return 'about:blank'
}
function cleanFlowView(value) {
  if (!value || typeof value !== 'object') return null
  const limit = (n, low, high, otherwise = 0) =>
    Number.isFinite(n) ? Math.min(high, Math.max(low, n)) : otherwise
  // Cameras saved before 'zoom' used another origin. Such a view is fitted again.
  const initialized = value.initialized === true && Number.isFinite(value.zoom)
  return {
    open: value.open === true,
    height: value.height ? limit(value.height, 180, 8192) : 0,
    zoom: limit(value.zoom, 0.1, 4, 1),
    x: initialized ? limit(value.x, -1e6, 1e6) : 0,
    y: initialized ? limit(value.y, -1e6, 1e6) : 0,
    initialized,
    selected: flowNode.test(value.selected) ? value.selected : null,
  }
}
const flowNode = /^[a-z]+:[\w.:-]{1,128}$/
function cleanFlowPositions(value) {
  return Object.fromEntries(
    Object.entries(value || {})
      .filter(([key, p]) => flowNode.test(key) && Number.isFinite(p?.x) && Number.isFinite(p?.y))
      .map(([key, { x, y }]) => [key, { x, y }])
      .slice(-2000),
  )
}

// Preserve legacy keys. Different providers can issue the same native ID.
function sessionKey(sessions, provider, id) {
  const scoped = provider + '/' + id
  const owner = sessions[id]
  return Object.hasOwn(sessions, scoped) || (owner && owner.provider !== provider) ? scoped : id
}

function profile(dir, test, screen) {
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 })
  const file = (name) => path.join(dir, name + '.json')
  const load = (name) => read(file(name), {}, true)
  let flowViews, flowPositions
  const optionsFile = file('options'),
    layoutFile = file('layout')
  let invalidOptions
  function readOptions() {
    const value = read(optionsFile, {}, (backup) => (invalidOptions = backup))
    // Earlier versions copied GTK preferences verbatim before desktop chat
    // supported this feature. Require an explicit opt-in on this desktop.
    if (
      value.chat_auto_allow !== false &&
      (value.desktop_chat_auto_allow_opt_in !== true || value.chat_auto_allow !== true)
    )
      delete value.chat_auto_allow
    if (typeof value.agy_cli_auto_allow !== 'boolean') delete value.agy_cli_auto_allow
    return value
  }
  let options = readOptions()
  const bounds = read(file('window'))
  const restored = !test && screen && require('./display.cjs').fitWindow(
    bounds, screen.getAllDisplays(), screen.getPrimaryDisplay?.(),
  )
  const drafts = new Map(Object.entries(load('chat-recovery')))
  let draftTimer, draftsDirty
  function writeDrafts() {
    if (!draftsDirty) return
    clearTimeout(draftTimer)
    draftTimer = undefined
    // A cold restart needs the new chat tab before it can match its draft.
    if (drafts.size && timer) flush()
    if (!drafts.size) fs.rmSync(file('chat-recovery'), { force: true })
    else save(file('chat-recovery'), Object.fromEntries(drafts))
    draftsDirty = false
  }
  function dirtyDrafts() {
    draftsDirty = true
    draftTimer ??= setTimeout(() => {
      try {
        writeDrafts()
      } catch (e) {
        console.error('Cannot save recovered chat text', e.message)
      }
    }, 200)
  }
  let timer, layout
  function flush() {
    clearTimeout(timer)
    timer = undefined
    if (!layout) return
    if (layout.spaces.length)
      save(
        layoutFile,
        { spaces: layout.spaces, current: layout.current, ssh: layout.ssh },
        function (key, value) {
          // The first layout can be saved before Chromium commits a navigation.
          const keep = options.persist_browser_session !== false
          if (key === 'initial_url' && this.type === 'browser')
            return keep ? savedBrowserUrl(value) : 'about:blank'
          if (!keep && key === 'title' && this.kind?.type === 'browser' && !this.title_locked)
            return 'Browser'
          return value
        },
      )
    else fs.rmSync(layoutFile, { force: true })
  }
  // Opening the profile can precede a failed host launch. Consume the snapshot
  // only once the renderer has attached the first layout to its terminals.
  const history = options.restore_terminal_scrollback === false ? {} : load('history')
  let pendingHistory = options.restore_terminal_scrollback !== false
  if (!pendingHistory) fs.rmSync(file('history'), { force: true })
  return {
    history,
    historyApplied() {
      if (!pendingHistory) return
      fs.rmSync(file('history'), { force: true })
      pendingHistory = false
    },
    ignoredRelease(version) {
      const target = file('ignored-update')
      if (version === undefined) return read(target)?.version
      save(target, { version })
    },
    // Cameras belong to a workspace; every workspace shares a session's position.
    flowView(workspace, value, moved) {
      if (!/^[0-9a-f-]{36}$/i.test(workspace)) throw Error('Invalid workspace')
      const path = file('session-views')
      flowViews ??= read(path)
      const positionsFile = file('session-positions')
      flowPositions ??= cleanFlowPositions(read(positionsFile))
      if (value === undefined)
        return { view: cleanFlowView(flowViews[workspace]), positions: flowPositions }
      const next = cleanFlowView(value)
      if (!next) throw Error('Invalid session view')
      delete flowViews[workspace]
      flowViews[workspace] = next
      flowViews = Object.fromEntries(Object.entries(flowViews).slice(-64))
      save(path, flowViews)
      if (!moved) return
      for (const key of Object.keys(moved)) delete flowPositions[key]
      flowPositions = cleanFlowPositions({ ...flowPositions, ...moved })
      save(positionsFile, flowPositions)
    },
    bookmarks(change) {
      const path = file('bookmarks')
      let items = []
      if (fs.existsSync(path)) {
        if (fs.statSync(path).size > 8 * 1024 * 1024) throw Error('Bookmarks file is too large')
        items = JSON.parse(fs.readFileSync(path, 'utf8'))
        if (
          !Array.isArray(items) ||
          items.some((b) => typeof b?.title !== 'string' || typeof b?.url !== 'string')
        )
          throw Error('Invalid bookmarks file')
      }
      if (change) {
        items = items.filter((item) => item.url !== change.url)
        if (!change.remove) items.unshift({ title: change.title || change.url, url: change.url })
        if (Buffer.byteLength(JSON.stringify(items)) > 8 * 1024 * 1024)
          throw Error('Bookmarks file is too large')
        save(path, items)
      }
      return items
    },
    recover(tabs) {
      const rows = []
      for (const [id, value] of drafts) {
        if (
          tabs.get(id)?.kind.type !== 'chat' ||
          typeof value?.draft !== 'string' ||
          !Array.isArray(value.pending) ||
          value.pending.some((p) => typeof p !== 'string')
        ) {
          drafts.delete(id)
          dirtyDrafts()
        } else {
          const agent = tabs.get(id).kind.agent
          const recipient = name => name === agent || name === require('./agent-switch.cjs').otherAgent(agent)
          if (!recipient(value.target)) delete value.target
          if (value.shared !== undefined && typeof value.shared !== 'string') value.shared = ''
          if (!Array.isArray(value.targets) || value.targets.length !== value.pending.length ||
              !value.targets.every(recipient)) delete value.targets
          if (!Array.isArray(value.contexts) || value.contexts.length !== value.pending.length ||
              !value.contexts.every(text => text === null || typeof text === 'string')) delete value.contexts
          if (!imageIds(value.draftFiles)) delete value.draftFiles
          if (
            !Array.isArray(value.pendingFiles) ||
            value.pendingFiles.length !== value.pending.length ||
            !value.pendingFiles.every(imageIds)
          )
            delete value.pendingFiles
          rows.push({ chat: id, recovery: value })
        }
      }
      return rows
    },
    saveDraft(id, value) {
      if (!value.draft && !value.draftFiles?.length && !value.pending.length) {
        if (drafts.delete(id)) dirtyDrafts()
        return
      }
      const next = new Map(drafts).set(id, value)
      if (Buffer.byteLength(JSON.stringify(Object.fromEntries(next))) > 8 * 1024 * 1024)
        throw Error('Chat recovery is full. The last saved draft was kept.')
      drafts.set(id, value)
      dirtyDrafts()
    },
    invalidOptions,
    sessions: load('sessions'),
    sessionKey(provider, id) {
      return sessionKey(this.sessions, provider, id)
    },
    accountUsage() {
      return Object.values(load('account-usage')).map(
        ({ provider, account, input, output, cost, missing }) => ({
          provider,
          account,
          input,
          output,
          cost,
          missing,
        }),
      )
    },
    detachChat(id) {
      for (const session of Object.values(this.sessions))
        if (session.surface === id) delete session.surface
      save(file('sessions'), this.sessions)
    },
    chatSummaries(provider) {
      const history = load('chat-history')
      const saved = Object.entries(this.sessions).filter(([, s]) => !provider || s.provider === provider)
      const prompts = archive.firstPrompts(dir, saved.map(([key]) => key))
      return saved.map(([key, { provider, sessionId, cwd, updated, title, surface, terminal }]) => {
        const first = prompts?.get(key) || history[key]?.find((m) => m.own && !m.receiptOnly)?.body
        return {
          provider,
          sessionId,
          cwd,
          updated,
          surface,
          terminal,
          saved: true,
          title: title || first?.trim().split('\n')[0].slice(0, 120) || sessionId,
        }
      })
    },
    // Keep a receipt, never a cancelled prompt, error payload or tool arguments.
    recordOutcome(provider, session, outcome, seconds) {
      const key = this.sessionKey(provider, session)
      archive.append(dir, load('chat-history'), key, [{
        own: true, automatic: true, receiptOnly: true,
        body: 'Request ' + outcome.toLowerCase(), outcome, outcomeSeconds: seconds,
      }])
    },
    verify(key, index, prompt, result) {
      archive.append(dir, load('chat-history'), key)
      return archive.verify(dir, key, index, prompt, result)
    },
    transcript(key, through) {
      const rows = archive.transcript(dir, key) || load('chat-history')[key] || []
      if (through === undefined) return rows
      const i = rows.findIndex((row) => row.own && row.checkpoint === through)
      let end = i + 1
      while (end < rows.length && (!rows[end].own || rows[end].steered)) end++
      if (!through || i < 0 || !rows.slice(i + 1, end).some((row) => !row.own))
        throw Error('This turn is no longer available.')
      // Status-only receipts belong to the original session, never to a provider checkpoint.
      return rows.slice(0, end).filter(row => !row.receiptOnly)
    },
    // Native checkpoints and indices stay local. Pin each earlier transcript at the switch
    // so reopening it independently cannot change this chat's context.
    timeline(key, current = this.transcript(key)) {
      const segments = [current]
      const seen = new Set([key])
      const cwd = this.sessions[key]?.cwd
      for (let link = this.sessions[key]?.previousChat; link; link = this.sessions[link.key].previousChat) {
        const source = this.sessions[link.key]
        if (seen.has(link.key) || !source || source.cwd !== cwd ||
            !Number.isSafeInteger(link.end) || link.end < 0) throw Error('Invalid chat history link.')
        seen.add(link.key)
        const rows = this.transcript(link.key).slice(0, link.end)
        for (const row of rows) {
          row.agent = source.provider
          row.archived = true
          delete row.checkpoint
          delete row.fileSession
        }
        segments.push(rows)
      }
      return segments.reverse().flat()
    },
    rewind(key, checkpoint) {
      if (!checkpoint) throw Error('A saved turn is required to rewind.')
      const rows = this.transcript(key, checkpoint)
      const index = rows.findIndex((m) => m.own && !m.steered && m.checkpoint === checkpoint)
      if (index < 0) throw Error('This turn is no longer available.')
      const prompt = rows[index]
      const before = rows.slice(0, index)
      if (!before.length && this.sessions[key]?.previousChat)
        throw Error('Cannot rewind across an agent switch.')
      const at = before.findLast((m) => m.own && !m.steered)?.checkpoint
      if (before.length && !at) throw Error('The preceding turn has no saved checkpoint.')
      const plan = { rows: before, at, draft: prompt.body, files: prompt.files || [] }
      // A branch copies visible messages, not the original session's backups.
      if (prompt.fileSession === this.sessions[key]?.sessionId && prompt.filesFrom)
        plan.filesFrom = prompt.filesFrom
      return plan
    },
    remember(session, turn, forkRows) {
      let id = this.sessionKey(session.provider, session.sessionId)
      const previous = this.sessions[id]
      // Older builds dropped session metadata after 100 entries, leaving unowned transcripts.
      const stored = !previous && load('chat-history')
      if (stored && id === session.sessionId && (Object.hasOwn(stored, id) || archive.transcript(dir, id)))
        id = session.provider + '/' + id
      session = { ...previous, ...session }
      if (turn?.stats?.usageTotal) session.usageTotal = turn.stats.usageTotal
      const next = { ...this.sessions, [id]: session }
      for (const [key, s] of Object.entries(next)) {
        if (key === id || !session.surface || s.surface !== session.surface) continue
        next[key] = { ...s }
        delete next[key].surface
      }
      if (Buffer.byteLength(JSON.stringify(next)) > 8 * 1024 * 1024)
        throw Error('Session index exceeds 8 MiB. The previous sessions were kept.')
      if (turn?.stats?.usage) {
        const ledger = load('account-usage')
        const archive = path.join(dir, 'usage-receipts.sqlite')
        if (require('./usage.cjs').record(ledger, session, turn, archive))
          save(file('account-usage'), ledger)
      }
      if (turn || ((session.parentId || forkRows) && !previous)) {
        // Keep just the visible exchange, only image IDs, never file paths or tool calls.
        const history = stored || load('chat-history')
        const exchange = []
        if (turn) {
          exchange.push({
            ...question(turn),
            checkpoint: turn.checkpoint,
            ...(session.provider === 'claude' && turn.filesFrom
              ? { fileSession: session.sessionId, filesFrom: turn.filesFrom }
              : {}),
            ...(turn.receipts?.length ? { receipts: turn.receipts } : {}),
          })
          // Steers belong to the initial checkpoint, even when the provider
          // accepted one after a partial response.
          const parts = turn.parts || [turn.answer]
          let next = 0,
            answer
          for (let i = 0; i <= parts.length; i++) {
            while (turn.steers?.[next]?.after === i) {
              exchange.push({ ...question(turn.steers[next++]), steered: true })
              answer = null
            }
            if (i === parts.length) break
            // Between steers, save one answer as a turn without steers does.
            if (answer) answer.body += '\n\n' + parts[i]
            else exchange.push((answer = { body: parts[i], stats: undefined }))
          }
          const last = exchange.findLast((row) => !row.own)
          last.stats = turn.stats
          if (turn.pulls?.length) last.pulls = turn.pulls
        }
        const parent = session.parentId && this.sessionKey(session.provider, session.parentId)
        const rows = [
          ...(history[id] ||
            forkRows ||
            (!previous && parent && this.sessions[parent] && history[parent]) ||
            []),
          ...exchange,
        ]
        const recent = []
        let size = 0
        // One oversized answer must not push every earlier row out of the budget.
        const fit = (row) =>
          !row.own && typeof row.body === 'string' && Buffer.byteLength(row.body) > 128 * 1024
            ? {
                ...row,
                body:
                  Buffer.from(row.body).subarray(0, 128 * 1024).toString().replace(/\uFFFD$/, '') +
                  '\n\n… (truncated in saved history)',
              }
            : row
        // Retry needs the entire prompt, including steers. JSON escaping can
        // push the newest exchange past the usual 512 KiB window.
        const batch = []
        let bytes = 0
        for (const original of rows.reverse()) {
          const row = fit(original)
          batch.push(row)
          bytes += Buffer.byteLength(JSON.stringify(row)) + 1
          if (!row.own || row.steered) continue
          if (recent.length && (size + bytes > 512 * 1024 || recent.length + batch.length > 200))
            break
          if (bytes > 2 * 1024 * 1024 || batch.length > 200)
            throw Error('Chat turn too large to save. The previous history was kept.')
          recent.push(...batch)
          size += bytes
          batch.length = 0
          bytes = 0
        }
        const keep = { [id]: recent.reverse() }
        for (const [key, messages] of Object.entries(history)) {
          if (key === id) continue
          size += Buffer.byteLength(JSON.stringify(messages)) + key.length + 8
          if (size > 4 * 1024 * 1024) break
          keep[key] = messages
        }
        const seed = !previous && (forkRows || (parent && this.sessions[parent] && this.transcript(parent)))
        archive.append(dir, seed ? { ...history, [id]: seed } : history, id, exchange)
        save(file('chat-history'), keep)
      }
      save(file('sessions'), next)
      this.sessions = next
    },
    snapshot(value) {
      if (options.restore_terminal_scrollback !== false) save(file('history'), value)
      pendingHistory = false
    },
    bounds: restored || {},
    maximized: !!restored && bounds.maximized === true,
    get options() {
      return options
    },
    configure(changes, resetGeneral = false) {
      if (changes || resetGeneral) {
        const value = applyChanges(options, changes, resetGeneral)
        if (changes?.restore_terminal_scrollback === false)
          fs.rmSync(file('history'), { force: true })
        save(optionsFile, value)
        options = value
      } else options = readOptions()
      return options
    },
    update(event) {
      layout = event
      // Animated terminal titles arrive faster than this delay. Do not restart it.
      timer ??= setTimeout(() => {
        try {
          flush()
        } catch (e) {
          console.error('Could not save layout', e.message)
        }
      }, 500)
    },
    finish(win) {
      flush()
      writeDrafts()
      if (!win.isDestroyed())
        save(file('window'), { ...win.getNormalBounds(), maximized: win.isMaximized() })
    },
    layoutFile: fs.existsSync(layoutFile) ? layoutFile : undefined,
  }
}
module.exports = { profile, read, save, writePrivate, renameAtomic, savedBrowserUrl, sessionKey }
