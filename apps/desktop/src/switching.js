// SPDX-License-Identifier: GPL-3.0-or-later
// Show a tab or workspace switch before the host confirms it. Until the new
// terminal is mounted, typed keys still go to the previous one.
const find = (n, id) =>
  n.kind === 'leaf'
    ? n.content.surfaces.some((t) => t.id === id) && n
    : find(n.first, id) || find(n.second, id)
const replace = (n, leaf) =>
  n.kind === 'leaf'
    ? n.id === leaf.id ? leaf : n
    : { ...n, first: replace(n.first, leaf), second: replace(n.second, leaf) }

// Returns the same layout when there is nothing to change.
function switched(layout, { id, workspace }) {
  const space = layout.spaces.find((w) => (id ? find(w.root, id) : w.id === workspace))
  // The host returns background tabs to their workspace.
  if (!space || space.background) return layout
  const pane = id && find(space.root, id)
  const current = !pane || (space.focus === pane.id && pane.content.active === id)
  if (current && layout.current === space.id) return layout
  const next = current ? space : {
    ...space,
    ...(space.name_locked === false && { name: pane.content.surfaces.find((t) => t.id === id).title }),
    focus: pane.id,
    root: replace(space.root, { ...pane, content: { ...pane.content, active: id } }),
  }
  return { ...layout, current: space.id, spaces: layout.spaces.map((w) => (w === space ? next : w)) }
}

let host, timer, show
let pending = []
const render = () => show(pending.reduce(switched, host))
export function hostLayout(layout, setLayout) {
  host = layout
  show = setLayout
  // The host applies switches in order and sends a layout after each one.
  if (pending.length && switched(host, pending[0]) === host) pending.shift()
  render()
}
export function switchTo(target) {
  if (!host) return
  pending.push(target)
  clearTimeout(timer)
  // The host may have refused a switch, or another client made a later one.
  timer = setTimeout(() => {
    pending = []
    render()
  }, 3000)
  render()
}
