// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState, useRef, useLayoutEffect, useEffect } from 'react'
import { thread } from './surfaces'
import './flow.css'

// Limit the scene to known relationships. A layout UUID is never a provider ID.
function sessionKey(s, id = s.sessionId) {
  return [s.terminalSurface || s.native ? 'terminal' : 'chat', s.provider, id].join(':')
}

function arrange(rows) {
  const byId = new Map()
  for (const s of rows) {
    const key = sessionKey(s)
    const parentKey = s.parentId ? sessionKey(s, s.parentId) : byId.get(key)?.parentKey
    byId.set(key, { ...s, title: s.title || byId.get(key)?.title, key, parentKey, children: [] })
  }
  const roots = []
  for (const node of byId.values()) {
    const parent = byId.get(node.parentKey)
    if (parent) parent.children.push(node)
    else roots.push(node)
  }
  let y = 0
  const nodes = []
  function visit(node, x) {
    node.x = x
    nodes.push(node)
    if (!node.children.length) node.y = y++ * 68
    else {
      for (const child of node.children) visit(child, x + 176)
      node.y = (node.children[0].y + node.children.at(-1).y) / 2
    }
  }
  for (const root of roots) if (root.children.length) visit(root, 0)
  return nodes
}

const initialView = { open: false, scale: 1, x: 0, y: 0, height: 0, offsets: {} }
// Only the small view record is read on workspace activation. The history
// reader and graph live for exactly as long as the panel is open.
export const SessionFlow = React.forwardRef(function SessionFlow({ ui, tab }, ref) {
  const workspace = ui.w.id
  const [view, setView] = useState(null)
  const latest = useRef(null)
  const pending = useRef(null)
  const timer = useRef(null)
  const flush = React.useCallback(() => {
    clearTimeout(timer.current)
    if (!pending.current) return
    const view = pending.current
    pending.current = null
    window.flowmux
      .service({ op: 'sessionView', workspace, view })
      .catch((e) => console.warn(e.message))
  }, [workspace])
  const change = React.useCallback(
    (next) => {
      const value = typeof next === 'function' ? next(latest.current || initialView) : next
      latest.current = value
      pending.current = value
      setView(value)
      clearTimeout(timer.current)
      if (value.open) timer.current = setTimeout(flush, 250)
      else flush()
    },
    [flush],
  )
  React.useImperativeHandle(
    ref,
    () => ({
      toggle(open) {
        const active = latest.current || initialView
        change({ ...active, open: open ?? !active.open })
      },
    }),
    [change],
  )
  useLayoutEffect(() => {
    let live = true
    window.flowmux
      .service({ op: 'sessionView', workspace })
      .then((saved) => {
        if (live && !latest.current) {
          latest.current = saved || initialView
          setView(latest.current)
        }
      })
      .catch((e) => console.warn(e.message))
    return () => {
      live = false
      flush()
    }
  }, [workspace, flush])
  return view?.open ? <Graph ui={ui} tab={tab} view={view} change={change} /> : null
})

function Graph({ ui, tab, view, change }) {
  const [nodes, setNodes] = useState([]),
    [revision, bump] = useState(0),
    [error, fail] = useState('')
  const current = ui.terminals.find((s) => s.terminalSurface === tab?.id)
  const active = current
    ? sessionKey(current)
    : sessionKey({ provider: tab?.kind.agent, sessionId: thread(tab?.id)?.sessionId })
  const live = JSON.stringify(ui.terminals)
  const [native, setNative] = useState([])
  const [historyError, setHistoryError] = useState('')
  // Rows arrive in two steps. Announce busy until both have been arranged.
  const [nativeBusy, setNativeBusy] = useState(true)
  const [nodesBusy, setNodesBusy] = useState(true)
  const folder = tab?.kind.cwd || ui.w?.cwd
  const remote = !!ui.w?.ssh
  useEffect(() => {
    setNative([])
    setHistoryError('')
    setNativeBusy(!!tab && !remote)
    if (!tab || remote) return
    let alive = true
    window.flowmux
      .service({ op: 'sessionFlow', id: tab.id, action: 'list' })
      .then(({ rows, warning }) => {
        if (alive) {
          setNative(rows)
          setNodesBusy(true)
          setNativeBusy(false)
          setHistoryError(warning || '')
        }
      })
      .catch((e) => {
        if (alive) {
          setNativeBusy(false)
          setHistoryError(e.message)
        }
      })
    return () => {
      alive = false
      window.flowmux.service({ op: 'sessionFlow', action: 'close' }).catch(() => {})
    }
  }, [folder, remote, revision, live, tab?.id])
  const surface = useRef(),
    drag = useRef(),
    space = useRef(false)
  const [size, setSize] = useState({ w: 0, h: 0 })
  const fit = () => change({ ...view, scale: 1, x: 0, y: 0, offsets: {} })
  const resize = (el, height) =>
    change({
      ...view,
      height: Math.max(180, Math.min(height, el.parentElement.parentElement.clientHeight - 120)),
    })
  useEffect(() => {
    let alive = true
    fail('')
    setNodesBusy(!!tab)
    if (!tab) {
      setNodes([])
      return
    }
    window.flowmux
      .service({ op: 'sessions', id: tab.id })
      .then((rows) => {
        if (alive) {
          setNodes(arrange([...rows, ...native, ...JSON.parse(live)]))
          setNodesBusy(false)
        }
      })
      .catch((e) => {
        if (alive) {
          fail(e.message)
          setNodesBusy(false)
        }
      })
    return () => {
      alive = false
    }
  }, [tab?.id, tab?.kind.cwd, active, live, native, revision, ui.chats.length, ui.agents.length])
  useLayoutEffect(() => {
    const el = surface.current
    // A fast history response can finish before the first resize notification.
    const measure = () => setSize({ w: el.clientWidth, h: el.clientHeight })
    measure()
    const observer = new el.ownerDocument.defaultView.ResizeObserver(measure)
    observer.observe(el)
    const wheel = (e) => {
      e.preventDefault()
      const r = el.getBoundingClientRect()
      change((v) => {
        const scale = Math.max(0.25, Math.min(5, v.scale * Math.exp(-0.001 * e.deltaY)))
        const delta = 1 - scale / v.scale
        return {
          ...v,
          scale,
          x: v.x + (e.clientX - r.x - r.width / 2 - v.x) * delta,
          y: v.y + (e.clientY - r.y - r.height / 2 - v.y) * delta,
        }
      })
    }
    el.addEventListener('wheel', wheel, { passive: false })
    return () => {
      observer.disconnect()
      el.removeEventListener('wheel', wheel)
    }
  }, [])
  const w = Math.max(0, ...nodes.map((n) => n.x)),
    h = Math.max(0, ...nodes.map((n) => n.y))
  const scale =
    Math.max(0.05, Math.min(1, (size.w - 24) / (w + 142), (size.h - 10) / (h + 58))) * view.scale
  const points = new Map(
    nodes.map((n) => [
      n.key,
      {
        x: (n.x - w / 2 + (view.offsets[n.key]?.x || 0)) * scale + size.w / 2 + view.x,
        y: (n.y - h / 2 + (view.offsets[n.key]?.y || 0)) * scale + size.h / 2 + view.y - 8,
      },
    ]),
  )
  const open = (node) => {
    if (!node.native) return ui.resume(node)
    const chat = tab.kind.type === 'chat' && ['codex', 'claude'].includes(node.provider)
    if (
      !chat &&
      (surface.current.ownerDocument.querySelector('[data-pane="' + ui.p.id + '"]')?.clientWidth ||
        0) < 480
    )
      return ui.toast(
        'Not enough space for a right split. Enlarge this pane before opening the session.',
      )
    return window.flowmux
      .service({
        op: 'sessionFlow',
        action: chat ? 'chat' : 'resume',
        id: tab.id,
        pane: ui.p.id,
        provider: node.provider,
        sessionId: node.sessionId,
      })
      .then((saved) => {
        if (saved) ui.resume(saved)
      })
      .catch((e) => ui.toast(e.message))
  }
  return (
    <section
      className="flow-strip"
      style={{ height: view.height || '33.333%' }}
      onKeyDown={(e) => {
        if (e.key === 'Escape') {
          e.preventDefault()
          e.stopPropagation()
          ui.toggle('Session Flow')
        }
      }}
    >
      <div className="flow-heading">
        <small title={historyError}>
          {nodes.length} sessions{historyError ? ' · Could not load some history' : ''}
        </small>
        <strong>Session Flow</strong>
        <div>
          <button title="Fit all families" onClick={fit}>
            Fit
          </button>
          <button title="Refresh native session history" onClick={() => bump((x) => x + 1)}>
            ↻
          </button>
          <button title="Close Session Flow" onClick={() => ui.toggle('Session Flow')}>
            ×
          </button>
        </div>
      </div>
      <div
        ref={surface}
        className="flow-canvas"
        role="group"
        aria-busy={nativeBusy || nodesBusy || !size.w || !size.h}
        tabIndex={0}
        aria-label="Session Flow graph"
        title="Scroll to zoom · drag a node to move it · drag space to pan · Space or middle-drag to pan over nodes · arrows to select · Enter to open"
        onKeyDown={(e) => {
          if (e.key === ' ') {
            e.preventDefault()
            space.current = true
          }
          if (!e.key.startsWith('Arrow') || !nodes.length) return
          e.preventDefault()
          const targets = Array.from(surface.current.querySelectorAll('button'))
          const index = targets.indexOf(e.target)
          const reverse = ['ArrowLeft', 'ArrowUp'].includes(e.key)
          targets[
            index < 0
              ? reverse
                ? targets.length - 1
                : 0
              : (index + (reverse ? -1 : 1) + targets.length) % targets.length
          ].focus()
        }}
        onKeyUp={(e) => {
          if (e.key === ' ') space.current = false
        }}
        onBlur={() => (space.current = false)}
        onPointerDown={(e) => {
          if (e.button > 1) return
          const target = e.target.closest('button')
          const id = e.button === 0 && !space.current && target?.dataset.key
          drag.current = { id, view, x: e.clientX, y: e.clientY, moved: !id }
          ;(target || surface.current).setPointerCapture(e.pointerId)
        }}
        onPointerMove={(e) => {
          const d = drag.current
          if (!d) return
          const x = e.clientX - d.x,
            y = e.clientY - d.y
          if (!d.moved && Math.hypot(x, y) < 4) return
          d.moved = true
          if (d.id) {
            const old = d.view.offsets[d.id] || { x: 0, y: 0 }
            change({
              ...d.view,
              offsets: {
                ...d.view.offsets,
                [d.id]: { x: old.x + x / scale, y: old.y + y / scale },
              },
            })
          } else change({ ...d.view, x: d.view.x + x, y: d.view.y + y })
        }}
        onPointerCancel={() => (drag.current = null)}
        onPointerUp={(e) => {
          if (drag.current?.moved) e.currentTarget.dataset.drag = 'yes'
          else delete e.currentTarget.dataset.drag
          drag.current = null
        }}
      >
        {error ||
          (!nodes.length && (
            <div>
              <strong>No session relationships yet</strong>
              <br />
              Fork a supported session or resume one with recorded relationships
            </div>
          ))}
        <svg aria-hidden="true">
          {nodes.map((n) => {
            const from = points.get(n.parentKey),
              to = points.get(n.key)
            return from && <line key={n.key} x1={from.x} y1={from.y} x2={to.x} y2={to.y} />
          })}
        </svg>
        {nodes.map((n) => {
          const { x, y } = points.get(n.key)
          const alive = n.terminalSurface
            ? ui.terminals.some(
                (s) => s.terminalSurface === n.terminalSurface && sessionKey(s) === n.key,
              )
            : !n.native &&
              ui.chats.some(
                (c) => c.t.kind.agent === n.provider && thread(c.t.id)?.sessionId === n.sessionId,
              )
          const label = n.title || n.sessionId
          const detail = alive
            ? 'Open session · select to focus'
            : !n.native || (tab?.kind.type === 'chat' && ['codex', 'claude'].includes(n.provider))
              ? 'Select to resume chat'
              : 'Select to resume in a right split'
          return (
            <button
              key={n.key}
              data-id={n.sessionId}
              data-key={n.key}
              data-live={alive}
              aria-current={n.key === active}
              title={[n.provider, label, detail].join(' · ')}
              style={{ left: x, top: y }}
              onClick={(e) => {
                if (!e.detail || !surface.current.dataset.drag) open(n)
              }}
            >
              <span>
                {label}
                {alive ? ' · open' : ''}
              </span>
            </button>
          )
        })}
      </div>
      <div
        className="flow-resize"
        role="separator"
        aria-label="Resize Session Flow"
        aria-orientation="horizontal"
        tabIndex={0}
        onPointerDown={(e) => e.currentTarget.setPointerCapture(e.pointerId)}
        onPointerMove={(e) => {
          if (e.currentTarget.hasPointerCapture(e.pointerId))
            resize(
              e.currentTarget,
              e.clientY - e.currentTarget.parentElement.getBoundingClientRect().top,
            )
        }}
        onKeyDown={(e) => {
          if (['ArrowUp', 'ArrowDown'].includes(e.key)) {
            e.preventDefault()
            resize(
              e.currentTarget,
              e.currentTarget.parentElement.clientHeight + (e.key === 'ArrowUp' ? -12 : 12),
            )
          }
        }}
      />
    </section>
  )
}
