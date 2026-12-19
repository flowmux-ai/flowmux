// SPDX-License-Identifier: GPL-3.0-or-later
// Match workspace_row_details and collect_subtitle_lines_excluding in the GTK window.
const priority = { blocked: 0, done: 1, working: 2, idle: 3, running: 4, unknown: 4 }
function shorten(path) {
  if (!path) return path
  const parts = path
    .replace(/^[a-z]:[\\/]/i, '')
    .split(/[\\/]+/)
    .filter((s) => s && s !== '.' && s !== '..')
  return parts.length <= 3 ? path : '.../' + parts.slice(-3).join('/')
}
function describe(t, ssh) {
  if (ssh?.[t.id]) return 'SSH-' + t.title
  if (t.kind.type === 'browser') return 'Browser-' + t.title
  if (t.kind.type === 'editor') return 'Editor-' + t.title
  return t.kind.cwd
}
function sidebarDetails(panes, agents, rank, ssh) {
  const recent = (id) => rank.get(id) ?? Infinity
  const compare = (a, b) => (a === b ? 0 : a < b ? -1 : 1)
  const entries = agents
    .slice()
    .sort(
      (a, b) =>
        (priority[a.agent.status] ?? 4) - (priority[b.agent.status] ?? 4) ||
        recent(a.p.id) - recent(b.p.id) ||
        compare(a.agent.name, b.agent.name) ||
        compare(a.t.id, b.t.id),
    )
    .slice(0, 4)
  const represented = new Set(entries.map((x) => x.p.id))
  const paths = []
  for (const p of panes.slice().sort((a, b) => recent(a.id) - recent(b.id))) {
    if (represented.has(p.id)) continue
    const t = p.content.surfaces.find((t) => t.id === p.content.active)
    if (!t) continue
    const label = describe(t, ssh)
    if (label)
      paths.push({ id: p.id, title: label, text: label === t.kind.cwd ? shorten(label) : label })
    if (paths.length === 3) break
  }
  return { entries, overflow: agents.length - entries.length, paths }
}
function timeUnit(age) {
  return age < 60_000 ? 1000 : age < 3_600_000 ? 60_000 : 3_600_000
}
function elapsed(since, now) {
  const age = Math.max(0, now - since)
  const unit = timeUnit(age)
  return Math.floor(age / unit) + (unit === 1000 ? 's' : unit === 60_000 ? 'm' : 'h')
}
// Wake only when a visible label can change. Batch different start times
// within the same second so a long list never ticks faster than once a second.
function nextAgentTick(agents, now) {
  let next = Infinity
  for (const { agent } of agents) {
    const age = Math.max(0, now - agent.since)
    const unit = timeUnit(age)
    next = Math.min(next, now + unit - (age % unit))
  }
  return Math.ceil(next / 1000) * 1000
}
module.exports = { sidebarDetails, shorten, priority, elapsed, nextAgentTick }
