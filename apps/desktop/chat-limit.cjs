// SPDX-License-Identifier: GPL-3.0-or-later
// Match flowmux-daemon's per-conversation limit events. The providers use
// different units for utilization and both seconds and milliseconds for resets.
function limit(reached, used, at) {
  const reset = at > 100000000000 ? at : at * 1000
  return {
    reached,
    used: Number.isFinite(used) ? Math.round(Math.max(0, Math.min(100, used))) : undefined,
    reset: Number.isFinite(at) && reset > 0 && reset <= 8640000000000000 ? reset : undefined,
  }
}
function codexLimit(data) {
  const percent = data?.primary?.usedPercent
  const used = Number.isSafeInteger(percent) && percent >= 0 ? percent : undefined
  return limit(data?.rateLimitReachedType != null || used >= 100, used, data?.primary?.resetsAt)
}
function claudeLimit(data) {
  const used = data?.utilization
  return limit(
    data?.status === 'rejected',
    Number.isFinite(used) && used <= 1 ? used * 100 : used,
    data?.resetsAt,
  )
}
function notice(limit, now = Date.now()) {
  if (!limit || limit.reset <= now || !(limit.reached || limit.used >= 90)) return ''
  const label = limit.reached
    ? 'The usage limit is reached.'
    : limit.used + '% of the usage limit is used.'
  if (!limit.reset) return label
  const date = new Date(limit.reset)
  const day = date.toDateString() === new Date(now).toDateString()
  const time = date.toLocaleString(undefined, {
    ...(!day && { month: 'short', day: 'numeric' }),
    hour: '2-digit',
    minute: '2-digit',
  })
  return label + (day ? ' It resets at ' : ' It resets on ') + time + '.'
}
// Account resets may be more than one setTimeout interval away.
function afterReset(at, run) {
  let timer
  function check() {
    const wait = at + 5000 - Date.now()
    if (wait <= 0) run()
    else timer = setTimeout(check, Math.min(wait, 2147483647))
  }
  check()
  return () => clearTimeout(timer)
}
module.exports = { codexLimit, claudeLimit, notice, afterReset }
