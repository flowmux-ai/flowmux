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
module.exports = { sidebarDetails, shorten, priority }
