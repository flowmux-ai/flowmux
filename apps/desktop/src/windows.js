// SPDX-License-Identifier: GPL-3.0-or-later
// Each workspace belongs to exactly one native window. All windows share
// the same host connection and xterm registry. Only layout data is partitioned.
const { send } = window.flowmux
const main = { key: null, doc: document, view: window }
const windows = new Map([[null, main]])
const owners = new Map()
const pending = new Set()

function release(key) {
  windowLost(key)
  send({ op: 'releaseWindow', workspace: key })
}

export function windowLost(key) {
  windows.delete(key)
  for (const [id, target] of owners)
    if (target === key) {
      owners.delete(id)
      pending.delete(id)
    }
}

export function launchWorkspace(key, params) {
  const workspace = crypto.randomUUID()
  if (key) {
    owners.set(workspace, key)
    pending.add(workspace)
  }
  send({ op: 'launch', workspace, ...params })
  return workspace
}
export function createWorkspace(key, source) {
  if (!key) return send({ op: 'workspace', source })
  const workspace = crypto.randomUUID()
  owners.set(workspace, key)
  pending.add(workspace)
  send({ op: 'workspace', workspace, source })
}

export function openWindow(id) {
  const workspace = crypto.randomUUID()
  const view = window.open('about:blank', 'flowmux-workspace-' + workspace)
  if (!view) return false
  try {
    const doc = view.document
    doc.title = 'Flowmux'
    doc.body.className = document.body.className
    const root = doc.createElement('div')
    root.id = 'root'
    doc.body.append(root)
    const link = doc.createElement('link')
    link.rel = 'stylesheet'
    link.href = document.querySelector('link[rel=stylesheet]').href
    link.onerror = () => {
      release(workspace)
    }
    link.onload = async () => {
      await Promise.allSettled([
        doc.fonts.load('14px "JetBrains Mono Variable"', 'W'),
        doc.fonts.load('13px "Inter Variable"', 'Flowmux'),
      ])
      if (view.closed) return
      windows.set(workspace, { key: workspace, doc, view, root })
      owners.set(workspace, workspace)
      pending.add(workspace)
      send({ op: id ? 'extract' : 'workspace', id, workspace })
    }
    doc.documentElement.style.setProperty(
      '--side',
      `max(var(--side-default), ${document.querySelector('aside')?.offsetWidth || 0}px)`,
    )
    doc.head.append(link)
    return true
  } catch {
    release(workspace)
    return false
  }
}

export function failedWindowRequest(id) {
  if (!pending.delete(id)) return
  const key = owners.get(id)
  owners.delete(id)
  if (key === id) release(key)
}

export function project(layout) {
  const groups = new Map([[null, []]])
  const visible = layout.spaces.filter((w) => !w.background)
  const background = layout.spaces.filter((w) => w.background)
  const positions = new Map(visible.map((space, i) => [space.id, i]))
  for (const space of visible) {
    pending.delete(space.id)
    const key = owners.get(space.id) ?? null
    if (!groups.has(key)) groups.set(key, [])
    groups.get(key).push(space)
  }
  for (const [key, target] of windows)
    if (target.keepEmpty && !groups.has(key)) groups.set(key, [])
  for (const id of owners.keys())
    if (!pending.has(id) && !layout.spaces.some((w) => w.id === id)) owners.delete(id)
  const result = []
  for (const [key, spaces] of groups) {
    const target = windows.get(key)
    const current =
      spaces.find((w) => w.id === layout.current) ||
      spaces.find((w) => w.id === target.selected) ||
      spaces[0]
    if (current && !target.selected) target.keepEmpty = false
    target.selected = current?.id
    result.push({
      target,
      spaces,
      background: key ? [] : background,
      current: current?.id,
      pids: layout.pids,
      ssh: layout.ssh,
      ssh_ready: layout.ssh_ready,
      positions,
    })
  }
  return result
}

// Run after React has moved the live terminal out of the old document.
export function commitWindows(views) {
  for (const [key, target] of windows) {
    if (!key) continue
    if (!views.some((v) => v.target === target)) {
      if (Array.from(pending).some((id) => owners.get(id) === key)) continue
      // The previous React tree can still reference this projection from
      // callbacks on the surviving pane. Drop its native document only
      // after the portal has unmounted and xterm is back in its new host.
      target.root = target.doc = target.view = null
      release(key)
    } else if (!target.shown) {
      target.shown = true
      send({ op: 'showWindow', workspace: key })
    }
  }
}

export function returnToMain(id, views, remote) {
  const primary = views[0]
  const w = primary.spaces.find((space) => space.id === primary.current)
  if (w && !remote && !w.ssh)
    send({ op: 'move', id, pane: w.focus, index: Number.MAX_SAFE_INTEGER })
  else send({ op: 'extract', id, workspace: crypto.randomUUID() })
  send({ op: 'showWindow' })
}

// GTK only tears off an unhandled drop outside the original window. A
// successful drop may not report dropEffect consistently across platforms.
let dragging
export function beginDrag(e, id) {
  dragging?.dispose()
  const view = e.currentTarget.ownerDocument.defaultView
  const cancel = (ev) => {
    if (ev.key === 'Escape' && dragging) dragging.canceled = true
  }
  view.addEventListener('keydown', cancel, true)
  dragging = { id, view, dispose: () => view.removeEventListener('keydown', cancel, true) }
}
export function acceptDrop(id) {
  if (dragging?.id === id) {
    dragging.dispose()
    dragging = null
  }
}
export function endDrag(e, id) {
  const drag = dragging
  if (!drag || drag.id !== id) return
  acceptDrop(id)
  if (drag.canceled || e.dataTransfer.dropEffect !== 'none') return
  const { clientX: x, clientY: y } = e
  if (x < 0 || y < 0 || x >= drag.view.innerWidth || y >= drag.view.innerHeight) openWindow(id)
}
