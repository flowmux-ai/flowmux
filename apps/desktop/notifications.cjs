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
// Keep transitions outside React state updaters. Never replay a completed
// turn just because its terminal was reattached or repainted.
function terminalTransition(turns, { presence: id, name, pid, sessionId, status }) {
  if (!name) {
    turns.delete(id)
    return
  }
  const previous = turns.get(id)
  const same = previous?.pid === pid && previous?.name === name && previous?.sessionId === sessionId
  if (same && (previous.status === status || status === 'unknown')) return
  turns.set(id, { pid, name, sessionId, status })
  if (!same) return
  if (status === 'blocked') return 'needs_input'
  if (status === 'done' && ['working', 'blocked'].includes(previous.status)) return 'turn_completed'
}
module.exports = { kinds, level, suppressed, osc99, terminalTransition }
