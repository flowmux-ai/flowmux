// SPDX-License-Identifier: GPL-3.0-or-later
// Notification levels and the OS notification policy, as the GTK app's
// flowmux-notify infer_level and should_suppress_notification.
const kinds = {
  info: 'Information',
  turn_completed: 'Completed',
  needs_input: 'Input request',
  error: 'Error',
}
// OSC option fields do not affect the level, only the message text.
function level(text) {
  const t = String(text).toLowerCase()
  if (t.includes('error') || t.includes('failed')) return 'error'
  if (['waiting', 'needs your input', 'attention', 'approval'].some((x) => t.includes(x)))
    return 'needs_input'
  return 'info'
}
// A focused source suppresses the OS notification unless it needs the user.
const suppressed = (level, sourceFocused) =>
  sourceFocused && level !== 'needs_input' && level !== 'error'
// OSC 99 is `options;body`. Without a separator the whole payload is the body.
function osc99(payload) {
  const at = payload.indexOf(';')
  return at < 0 ? payload : payload.slice(at + 1)
}
// GTK uses the first line of the submitted task, never the next draft or queue.
function chatTask(chat, fallback) {
  const prompt = chat.messages.findLast((m) => m.own && !m.steered)?.body
  const line = prompt?.trimStart().split(/[\r\n]/, 1)[0].trimEnd() || fallback || ''
  return Array.from(line.slice(0, 320)).slice(0, 160).join('')
}
// Keep transitions outside React state updaters. Never replay a completed
// turn just because its terminal was reattached or repainted.
function terminalTransition(turns, event) {
  const { presence: id, name, pid, sessionId, status, outcome, detail, progress } = event
  if (!name) {
    turns.delete(id)
    return
  }
  const previous = turns.get(id)
  const same = previous?.pid === pid && previous?.name === name && previous?.sessionId === sessionId
  if (same && status === 'unknown') return
  // Screen-only completions carry no result. Keep the last task across approval waits.
  let task = same && ['working', 'blocked'].includes(previous.status) ? previous.task : undefined
  if (status === 'working') {
    const action = (detail || progress)?.replace(/\s+\(\d+[smh]\b.*$/, '').trim()
    if (action && !/^(working|thinking|processing|running subagents)[.…]*$/i.test(action)) task = action
  }
  turns.set(id, { pid, name, sessionId, status, task })
  if (!same || previous.status === status) return
  if (status === 'blocked') return 'needs_input'
  if (!['working', 'blocked'].includes(previous.status)) return
  if (outcome === 'failed') return 'error'
  if (status === 'done' && !['canceled', 'unknown'].includes(outcome)) return 'turn_completed'
}
// The same text from one tab within eight seconds is one notification.
function repeats(recent, { id, title, body, level, time }) {
  const key = JSON.stringify([title, body, level])
  const last = recent.get(id)
  if (last?.key === key && time - last.time < 8000) return true
  recent.set(id, { key, time })
  return false
}
// Newest first, at most 50. The oldest read entry makes room for a new one.
function remember(old, notice) {
  const list = [notice, ...old]
  const read = list.findLastIndex((n) => n.read)
  if (list.length > 50) list.splice(read > 0 ? read : -1, 1)
  return list
}
module.exports = {
  kinds,
  level,
  suppressed,
  osc99,
  chatTask,
  terminalTransition,
  repeats,
  remember,
}
