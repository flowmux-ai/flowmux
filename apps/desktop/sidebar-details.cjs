// SPDX-License-Identifier: GPL-3.0-or-later
// Match workspace_row_details and collect_subtitle_lines_excluding in the GTK window.
const priority = { blocked: 0, failed: 1, done: 2, working: 3, idle: 4, running: 5, unknown: 5 }
// A result the user has seen no longer needs attention.
function attention({ status, outcome, seen }) {
  const state = status !== 'done' ? status : seen ? 'idle' : outcome === 'failed' ? 'failed' : status
  return priority[state] ?? 5
}
function shorten(path) {
  if (!path) return path
  const parts = path
    .replace(/^[a-z]:[\\/]/i, '')
    .split(/[\\/]+/)
    .filter((s) => s && s !== '.' && s !== '..')
  return parts.length <= 3 ? path : '.../' + parts.slice(-3).join('/')
}
function surfaceTitle(t) {
  if (!t || t.title_locked || t.kind.type !== 'terminal') return t?.title
  // Expand only titles truncated by flowmux_core::truncate_tab_title.
  const folder = t.kind.cwd?.split(/[\\/]/).filter(Boolean).at(-1)
  if (folder && [...folder].length > 17 && t.title === [...folder].slice(0, 17).join('') + '...')
    return folder
  return t.title
}
// The focused tab's title goes below the workspace name, unless the name or a
// detail line already shows it.
function focusedTitle(name, pane, paths) {
  const t = pane?.content.surfaces.find((t) => t.id === pane.content.active)
  const title = surfaceTitle(t)
  const path = paths.find((x) => x.id === pane?.id)
  const folder = t?.kind.cwd?.split(/[\\/]/).filter(Boolean).at(-1)
  if (!title || title === name || title === folder || (path && path.title !== t.kind.cwd)) return null
  return title
}
function describe(t, ssh) {
  if (ssh?.[t.id]) return 'SSH-' + t.title
  if (t.kind.type === 'browser') return 'Browser-' + t.title
  if (t.kind.type === 'editor') return 'Editor-' + t.title
  return t.kind.cwd
}
function sidebarDetails(panes, bySurface, rank, ssh) {
  const recent = (id) => rank.get(id) ?? Infinity
  const compare = (a, b) => (a === b ? 0 : a < b ? -1 : 1)
  const agents = []
  for (const p of panes) {
    for (const t of p.content.surfaces) {
      const agent = bySurface.get(t.id)
      if (agent) agents.push({ p, t, agent })
    }
  }
  const entries = agents
    .sort(
      (a, b) =>
        attention(a.agent) - attention(b.agent) ||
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
module.exports = { surfaceTitle, focusedTitle, sidebarDetails, shorten, attention, elapsed, nextAgentTick }
