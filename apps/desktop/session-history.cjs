// SPDX-License-Identifier: GPL-3.0-or-later
const { spawn } = require('node:child_process')
const { createInterface } = require('node:readline')
const { binary } = require('./transport.cjs')
const run = require('node:util').promisify(require('node:child_process').execFile)

// A graph refresh is independent of the panel's current provider and selection.
exports.sessionFlow = function (settings, agentFile, isolated) {
  const senders = new WeakMap()
  return async function (sender, q, host) {
    if (!senders.has(sender)) senders.set(sender, new Map())
    // Every native window shares the sender, so a graph names itself.
    const active = senders.get(sender)
    const previous = active.get(q.panel)
    if (q.action === 'close') {
      previous?.controller.abort()
      active.delete(q.panel)
      return
    }
    if (q.action === 'resume' || q.action === 'chat') {
      const node = previous?.sessions.get(q.provider + ':' + q.sessionId)
      if (!host || !(node?.available || node?.restore)) throw Error('Refresh session history')
      if (q.action === 'chat') {
        if (!['codex', 'claude'].includes(q.provider)) throw Error('Unsupported chat provider')
        const source = reader(q.provider, isolated)
        try {
          const { rows } = await source.read()
          const row = rows.find((s) => s.sessionId === q.sessionId)
          if (!row) throw Error('Refresh session history')
          const result = await source.read({ index: row.index, action: 'chat' })
          return importChat(settings, { ...row, provider: q.provider }, result.messages)
        } finally {
          source.stop()
        }
      }
      host.send({
        op: 'resumeSession',
        pane: q.pane,
        provider: q.provider,
        session: q.sessionId,
        cwd: node.cwd,
        yolo: false,
        split: true,
        ...(!node.available && { fork_of: node.restore }),
      })
      return
    }
    previous?.controller.abort()
    const graph = { controller: new AbortController(), sessions: new Map() }
    active.set(q.panel, graph)
    try {
      const { stdout } = await run(
        binary(),
        ['--session-lineage', ...(isolated ? [isolated] : [])],
        {
          windowsHide: true,
          env: { ...process.env, FLOWMUX_DESKTOP_AGENT_FILE: agentFile },
          signal: graph.controller.signal,
          timeout: 30000,
          maxBuffer: 16 * 1024 * 1024,
        },
      )
      const result = JSON.parse(stdout)
      for (const row of result.rows) graph.sessions.set(row.provider + ':' + row.sessionId, row)
      return result
    } catch (error) {
      if (graph.controller.signal.aborted) return { rows: [], warnings: [] }
      throw error
    }
  }
}

// One reader while a provider is selected. Closing the panel releases its index.
function reader(provider, isolated) {
  const child = spawn(binary(), ['--session-history', provider, ...(isolated ? [isolated] : [])], {
    windowsHide: true,
  })
  const pending = []
  let failure,
    diagnostic = ''
  function stop(err = Error('Session panel closed')) {
    if (failure) return
    failure = err
    child.kill()
    for (const request of pending.splice(0)) request.reject(err)
  }
  child.stderr.setEncoding('utf8').on('data', (data) => {
    diagnostic = (diagnostic + data).slice(-512)
  })
  child.on('error', stop)
  child.stdin.on('error', stop)
  child.on('close', () => stop(Error(diagnostic.trim() || 'History reader stopped')))
  createInterface({ input: child.stdout }).on('line', (line) => {
    const request = pending.shift()
    if (!request) return
    try {
      const value = JSON.parse(line)
      if (value.error) throw Error(value.error)
      request.resolve(value)
    } catch (err) {
      request.reject(err)
    }
  })
  function read(message) {
    return new Promise((resolve, reject) => {
      if (failure) return reject(failure)
      pending.push({ resolve, reject })
      if (message) child.stdin.write(JSON.stringify(message) + '\n')
    })
  }
  return { read, stop }
}

// A title can suggest a copy candidate, never a binding for resume or control.
exports.codexCopyCandidate = async function (title, cwd, isolated) {
  const split = title.lastIndexOf(' | ')
  if (split < 1 || !cwd) return
  const name = title.slice(0, split).replace(/^[\s\u2800-\u28ff]+|[\s\u2800-\u28ff]+$/gu, '')
  const source = reader('codex', isolated)
  try {
    const { rows } = await source.read()
    const matches = rows.filter((row) => row.cwd === cwd && row.title === name)
    if (matches.length === 1) return matches[0].sessionId
  } finally {
    source.stop()
  }
}

exports.historyPanels = function (settings, isolated) {
  const senders = new WeakMap()
  return async function (sender, q, host) {
    if (!senders.has(sender)) {
      const all = new Map()
      const closeAll = () => {
        for (const panel of all.values()) panel.reader?.stop()
        all.clear()
      }
      senders.set(sender, all)
      sender.once('destroyed', closeAll)
      sender.on('render-process-gone', closeAll)
    }
    // Every native window shares the sender, so a panel names itself.
    const panels = senders.get(sender)
    const close = () => {
      panels.get(q.panel)?.reader?.stop()
      panels.delete(q.panel)
    }
    if (q.action === 'close') return close()
    if (q.action === 'list') {
      close()
      const provider = q.provider
      if (
        provider &&
        !['claude', 'codex', 'opencode', 'antigravity', 'cline', 'gemini'].includes(provider)
      )
        throw Error('Unknown agent')
      const panel = { rows: [] }
      panels.set(q.panel, panel)
      const saved = settings.chatSummaries(provider === 'antigravity' ? 'agy' : provider)
      const ids = new Set(saved.map((s) => s.sessionId))
      let error
      if (provider) {
        try {
          panel.reader = reader(provider, isolated)
          const { rows } = await panel.reader.read()
          for (const row of rows) {
            if (ids.has(row.sessionId)) continue
            ids.add(row.sessionId)
            panel.rows.push({ ...row, provider })
          }
        } catch (err) {
          error = err.message
        }
      }
      panel.rows.push(...saved)
      panel.rows.sort((a, b) => b.updated - a.updated)
      return { rows: panel.rows, error }
    }
    const panel = panels.get(q.panel)
    const row = panel?.rows.find((s) => s.provider === q.provider && s.sessionId === q.sessionId)
    if (!row) throw Error('Refresh the session list')
    const { provider, sessionId, cwd, index } = row
    if (row.saved) {
      const key = settings.sessionKey(provider, sessionId)
      const saved = settings.sessions[key]
      if (saved?.provider !== provider || saved.cwd !== cwd) throw Error('Refresh the session list')
      if (saved.terminal) {
        if (q.action === 'preview') return { preview: 'Imported GTK terminal session' }
        if (q.action !== 'terminal') throw Error('Resume this session in a terminal')
        if (!host) throw Error('Desktop host unavailable')
        host.send({
          op: 'resumeSession',
          pane: q.pane,
          provider,
          session: sessionId,
          cwd,
          yolo: false,
          ...(saved.context && { storage: saved.context }),
        })
        return
      }
      if (q.action === 'preview')
        return {
          preview: settings
            .timeline(key)
            .map((m) => (m.own ? 'You' : m.agent || provider) + '\n' + m.body)
            .join('\n\n'),
        }
      if (q.action === 'chat') return saved
      throw Error('Cannot launch a saved chat as a terminal')
    }
    const result = await panel.reader.read({ index, action: q.action })
    if (panels.get(q.panel) !== panel) throw Error('Session list changed')
    if (q.action === 'preview') return result
    if (q.action === 'terminal') {
      if (!host) throw Error('Desktop host unavailable')
      host.send({
        op: 'resumeSession',
        pane: q.pane,
        provider,
        session: sessionId,
        cwd,
        yolo: q.yolo === true,
      })
      return
    }
    if (q.action !== 'chat' || !result.messages) throw Error('Unknown history action')
    return importChat(settings, row, result.messages)
  }
}

function importChat(settings, row, messages) {
  const { provider, sessionId, cwd } = row
  const saved = settings.sessions[settings.sessionKey(provider, sessionId)]
  if (saved) {
    if (saved.provider !== provider || saved.cwd !== cwd) throw Error('Session ID already in use')
    return saved
  }
  const imported = { provider, sessionId, cwd, title: row.title, updated: Date.now() }
  settings.remember(imported, undefined, messages)
  return imported
}
