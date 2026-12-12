// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState, useRef, useLayoutEffect, useEffect } from 'react'
import { thread } from './surfaces'
import './flow.css'

// Limit the scene to known relationships. A layout UUID is never a provider ID.
function sessionKey(s, id = s.sessionId) {
  return [s.terminalSurface ? 'terminal' : 'chat', s.provider, id].join(':')
}

function arrange(rows) {
  const byId = new Map(
    rows.map((s) => {
      const key = sessionKey(s)
      return [key, { ...s, key, parentKey: s.parentId && sessionKey(s, s.parentId), children: [] }]
    }),
  )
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

export function SessionFlow({ ui, tab }) {
  const [nodes, setNodes] = useState([]),
    [revision, bump] = useState(0),
    [error, fail] = useState('')
  const current = ui.terminals.find((s) => s.terminalSurface === tab?.id)
  const active = current
    ? sessionKey(current)
    : sessionKey({ provider: tab?.kind.agent, sessionId: thread(tab?.id)?.sessionId })
  const live = JSON.stringify(ui.terminals)
  const surface = useRef(),
    drag = useRef(),
    space = useRef(false)
  const [size, setSize] = useState({ w: 0, h: 0 })
  const [view, change] = useState({ scale: 1, x: 0, y: 0, offsets: {} })
  const fit = () => change({ scale: 1, x: 0, y: 0, offsets: {} })
  useEffect(() => {
    let alive = true
    fail('')
    if (!tab) {
      setNodes([])
      return
    }
    window.flowmux
      .service({ op: 'sessions', id: tab.id })
      .then((rows) => {
        if (alive) setNodes(arrange([...rows, ...JSON.parse(live)]))
      })
      .catch((e) => {
        if (alive) fail(e.message)
      })
    return () => {
      alive = false
    }
  }, [tab?.id, tab?.kind.cwd, active, live, revision, ui.chats.length, ui.agents.length])
  useLayoutEffect(() => {
    const el = surface.current
    const observer = new el.ownerDocument.defaultView.ResizeObserver(() =>
      setSize({ w: el.clientWidth, h: el.clientHeight }),
    )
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
  const open = (node) => ui.resume(node)
  return (
    <section className="flow-strip">
      <div className="flow-heading">
        <small>{nodes.length} sessions</small>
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
        aria-label="Session Flow graph"
        onKeyDown={(e) => {
          if (e.key === ' ') {
            e.preventDefault()
            space.current = true
          }
          if (!e.key.startsWith('Arrow') || !nodes.length) return
          e.preventDefault()
          const targets = Array.from(surface.current.querySelectorAll('button'))
          targets[
            (targets.indexOf(e.target) +
              (['ArrowLeft', 'ArrowUp'].includes(e.key) ? -1 : 1) +
              targets.length) %
              targets.length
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
            : ui.chats.some(
                (c) => c.t.kind.agent === n.provider && thread(c.t.id)?.sessionId === n.sessionId,
              )
          return (
            <button
              key={n.key}
              data-id={n.sessionId}
              data-key={n.key}
              data-live={alive}
              aria-current={n.key === active}
              title={n.provider + ' · ' + n.sessionId}
              style={{ left: x, top: y }}
              onClick={(e) => {
                if (!e.detail || !surface.current.dataset.drag) open(n)
              }}
            >
              <span>
                {n.provider} · {n.sessionId.slice(0, 8)}
              </span>
            </button>
          )
        })}
      </div>
    </section>
  )
}
