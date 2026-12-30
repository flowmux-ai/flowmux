// SPDX-License-Identifier: GPL-3.0-or-later
// Anchor work to the preceding message. Work never counts as a user message,
// a fork point or assistant text when building a handoff.
const kinds = ['plan', 'summary', 'read', 'command', 'file change', 'agent', 'tool call']
function outputImage(body) {
  return /^!\[(?<alt>[^\r\n]{0,320})\]\((?<path>flowmux-image:[a-f0-9]{32}\.[a-z]+)\)$/.exec(body)?.groups
}
function chatDetail(chat) {
  if (chat.approval) return chat.approval.title
  if (chat.status === 'working') {
    for (let i = chat.messages.length - 1; i >= 0; i--) {
      const message = chat.messages[i]
      const running = message.work?.findLast((row) => row.running && row.kind !== 'summary')
      if (running) return running.title
      if (message.own && !message.steered) break
    }
    return chat.activity
  }
  const reply = chat.messages.at(-1)
  if (chat.status === 'done' && reply && !reply.own) {
    const image = outputImage(reply.body)
    const text = image ? image.alt.replace(/\\([\\[\]])/g, '$1') : reply.body
    return text.trim().slice(0, 160).toWellFormed().replace(/\s+/g, ' ')
  }
}
function summary(rows) {
  const parts = []
  for (const kind of kinds) {
    const count = rows.filter((row) => row.kind === kind).length
    const plural = kind === 'summary' ? 'summaries' : kind + 's'
    if (count) parts.push(count + ' ' + (count === 1 ? kind : plural))
  }
  const failed = rows.filter((row) => row.failed).length
  if (failed) parts.push(failed + ' failed')
  for (const state of ['Stopped', 'Incomplete']) {
    const count = rows.filter((row) => row.interrupted === state).length
    if (count) parts.push(count + ' ' + state.toLowerCase())
  }
  const running = rows.findLast((row) => row.running)
  if (running) parts.push('Running · ' + running.title)
  return parts.join(' · ')
}
const ongoing = (row) => row.background && row.running
function updateWork(chat, change) {
  const { messages } = chat
  if (!messages.length) return
  const turn = (chat.workTurn ??= 0)
  // An update can arrive after another message or a steering input, and background
  // work also reports after its turn.
  const owns = (id) =>
    id && messages.findLast((m) => m.work?.some((row) => row.id === id) &&
      (m.workTurn === turn || m.work.some(ongoing)))
  const held = owns(change.id) || owns(change.parent)
  const owner = held || messages.at(-1)
  const rows = owner.workTurn === turn || held ? owner.work : []
  const at = rows.findIndex((row) => row.id === change.id)
  if (at < 0 && !change.title) return
  const old = rows[at]
  // ACP sends a replacement plan snapshot each time a step changes.
  if (old && !old.running && !(old.kind === 'plan' && change.kind === 'plan')) return
  const row = { ...old, ...change }
  if (change.detail !== undefined) delete row.omitted
  if (change.output !== undefined) {
    row.detail = [old.detail, change.output].filter(Boolean).join('\n\n')
    delete row.output
  }
  if (!held) owner.workTurn = turn
  owner.work = at < 0 ? [...rows, row] : rows.with(at, row)
  chat.workVersion = (chat.workVersion || 0) + 1
  trimWork(messages)
}
function mergeWork(chat, restored) {
  const byCheckpoint = new Map(restored.map((row) => [row.checkpoint, row.work]))
  for (const message of chat.messages) {
    if (!message.own || message.steered || message.work || !byCheckpoint.has(message.checkpoint))
      continue
    message.work = byCheckpoint.get(message.checkpoint)
    message.workTurn = -1
  }
  trimWork(chat.messages)
  chat.workVersion = (chat.workVersion || 0) + 1
}
function trimWork(messages) {
  // Keep the most recent items even for long, output-heavy conversations.
  let left = 128,
    budget = 256 * 1024
  for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i]
    if (!m.work) continue
    if (m.work.length > left) m.work = left ? m.work.slice(-left) : []
    left -= m.work.length
    for (let j = m.work.length - 1; j >= 0; j--) {
      const entry = m.work[j]
      if (entry.detail.length > budget)
        m.work = m.work.with(j, { ...entry, detail: '', omitted: true })
      budget = Math.max(0, budget - entry.detail.length)
    }
  }
}
function finishWork(chat, status) {
  if (chat.workTurn == null) return
  for (const message of chat.messages) {
    if (message.workTurn !== chat.workTurn) continue
    // Background work, with its own steps, goes on after the turn that started it.
    const kept = (id) => ['done', 'idle'].includes(status) &&
      message.work.some((row) => row.id === id && ongoing(row))
    message.work = message.work.map((row) =>
      row.running && !kept(row.id) && !kept(row.parent)
        ? { ...row, running: false, interrupted: status === 'idle' ? 'Stopped' : 'Incomplete' }
        : row,
    )
  }
  chat.workTurn++
}
const matchesWork = (row, query) =>
  query && (row.title.toLowerCase().includes(query) || row.detail.toLowerCase().includes(query))
// Add usage to the chat's totals. A turn may report again after its background
// agents finish. That usage includes the previous report, so count the difference.
function account(c, { context, usage, elapsed }, previous) {
  if (
    Number.isSafeInteger(context?.used) &&
    context.used >= 0 &&
    Number.isSafeInteger(context.window) &&
    context.window > 0
  )
    c.context = context
  if (Number.isSafeInteger(elapsed) && elapsed >= 0) c.elapsed = elapsed
  if (!usage) return
  const { input_tokens: input, output_tokens: output, cost } = usage
  if (![input, output].every((n) => Number.isSafeInteger(n) && n >= 0)) return
  if (!c.tokens) c.cost = 0
  c.cost = Number.isFinite(c.cost) && Number.isFinite(cost) ? c.cost + cost - (previous?.cost || 0) : undefined
  c.input = (c.input || 0) + input - (previous?.input_tokens || 0)
  c.output = (c.output || 0) + output - (previous?.output_tokens || 0)
  c.tokens = c.input + c.output
}
// A host snapshot replaces the transcript, so its rows also replace the totals.
function restoreUsage(chat, rows) {
  for (const key of ['context', 'cost', 'input', 'output', 'tokens', 'turnUsage']) chat[key] = undefined
  for (const row of rows) {
    if (row.switched) chat.context = undefined
    if (row.stats) account(chat, row.stats)
  }
}
module.exports = { account, ongoing, restoreUsage, chatDetail, outputImage, summary, updateWork, finishWork, matchesWork, mergeWork }
