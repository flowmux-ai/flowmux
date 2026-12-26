// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState, useRef, useLayoutEffect, useEffect, useMemo } from 'react'
import { useToolTitle } from './icons'
import { flowGraph, Layout } from './flow-scene'
import { mountScene } from './flow-canvas'
import './flow.css'

const initialView = { open: false, height: 0, x: 0, y: 0, zoom: 1, initialized: false, selected: null }
// Only the small view record is read on workspace activation. The history
// reader and graph live for exactly as long as the panel is open.
export const SessionFlow = React.forwardRef(function SessionFlow({ ui, tab }, ref) {
  const workspace = ui.w.id
  const [view, setView] = useState(null)
  const latest = useRef(null)
  const layout = useRef(null)
  const pending = useRef(null)
  const timer = useRef(null)
  const flush = React.useCallback(() => {
    clearTimeout(timer.current)
    if (!pending.current) return
    const { view, positions } = pending.current
    pending.current = null
    window.flowmux
      .service({ op: 'sessionView', workspace, view, positions })
      .catch((e) => console.warn(e.message))
  }, [workspace])
  // The scene moves its own nodes. Only the panel's state and height render.
  const change = React.useCallback(
    (patch, positions = pending.current?.positions) => {
      const value = { ...(latest.current || initialView), ...patch }
      latest.current = value
      pending.current = { view: value, positions }
      if ('open' in patch || 'height' in patch) setView(value)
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
        layout.current ??= new Layout()
        change({ open: open ?? !latest.current?.open })
      },
    }),
    [change],
  )
  useLayoutEffect(() => {
    let live = true
    window.flowmux
      .service({ op: 'sessionView', workspace })
      .then((saved) => {
        if (!live || latest.current) return
        layout.current = new Layout()
        layout.current.positions = new Map(Object.entries(saved.positions))
        latest.current = saved.view || initialView
        setView(latest.current)
      })
      .catch((e) => console.warn(e.message))
    return () => {
      live = false
      flush()
    }
  }, [workspace, flush])
  return view?.open ? <Graph ui={ui} tab={tab} view={view} change={change} layout={layout.current} /> : null
})

function Graph({ ui, tab, view, change, layout }) {
  const [panel] = useState(() => crypto.randomUUID())
  const closeTitle = useToolTitle('Close Session Flow')
  const [data, setData] = useState(null)
  const [busy, setBusy] = useState(true)
  const [revision, refresh] = useState(0)
  const [note, setNote] = useState('')
  const remote = !!ui.w.ssh
  const open = JSON.stringify(ui.sessions)
  useEffect(() => {
    let alive = true
    setBusy(true)
    const { service } = window.flowmux
    Promise.all([
      remote
        ? { rows: [], warnings: [] }
        : service({ op: 'sessionFlow', panel, action: 'list' }).catch((e) => ({ rows: [], warnings: [e.message] })),
      service({ op: 'sessions' }),
    ])
      .then(([{ rows, warnings }, saved]) => {
        if (!alive) return
        setData({ native: rows, warnings, saved })
        setNote('')
      })
      .catch((e) => alive && setNote('Session Flow unavailable: ' + e.message))
      .finally(() => alive && setBusy(false))
    return () => {
      alive = false
      service({ op: 'sessionFlow', panel, action: 'close' }).catch(() => {})
    }
  }, [open, remote, revision])
  const hosted = JSON.stringify(ui.managed.map(({ instance, provider, sessionId, local, ready }) => ({ instance, provider, sessionId, local, ready })))
  const graph = useMemo(
    () =>
      flowGraph({
        native: data?.native || [],
        saved: data?.saved || [],
        open: JSON.parse(open),
        hosted: remote ? [] : JSON.parse(hosted),
        workspace: ui.w.id,
      }),
    [data, open, hosted, remote, ui.w.id],
  )
  const chat = (node) => tab?.kind.type === 'chat' && ['codex', 'claude'].includes(node.provider)
  const describe = (node) =>
    [
      node.provider,
      node.title || node.sessionId,
      node.running
        ? 'Open session · select to focus'
        : node.detached
          ? 'Background session · select to reconnect'
          : !node.available
            ? 'Cannot resume: native history or project directory is unavailable'
            : (chat(node) && (node.saved || node.native)) || !(node.native || node.restore)
              ? 'Select to resume chat'
              : node.native
                ? 'Select to resume in a right split'
                : 'Select to resume from parent history',
    ].join(' · ')
  const launch = async (node) => {
    if (node.running) return ui.focusAgent(node.running)
    if (node.detached) return ui.openHosted(ui.managed.find((row) => row.instance === node.detached.instance), ui.p.id)
    if (node.saved && (chat(node) || !(node.native || node.restore))) return ui.resume(node.saved)
    const action = chat(node) && node.native ? 'chat' : 'resume'
    const pane = surface.current.ownerDocument.querySelector('[data-pane="' + ui.p.id + '"]')
    if (action === 'resume' && (pane?.clientWidth || 0) < 480)
      throw Error('Not enough space for a right split. Enlarge this pane before opening the session.')
    const saved = await window.flowmux.service({
      op: 'sessionFlow',
      panel,
      action,
      pane: ui.p.id,
      provider: node.provider,
      sessionId: node.sessionId,
    })
    if (saved) ui.resume(saved)
  }
  const activate = (key) => {
    const node = graph.nodes.find((n) => n.key === key)
    if (!node) return
    setNote(describe(node))
    if (!node.available) return
    scene.current.choose(key)
    launch(node).catch((e) => {
      setNote(e.message)
      ui.toast(e.message)
    })
  }
  const surface = useRef(),
    scene = useRef(),
    handlers = useRef()
  handlers.current = {
    activate,
    select: (key) => setNote(describe(graph.nodes.find((n) => n.key === key))),
    save: change,
  }
  useLayoutEffect(() => {
    const on = Object.fromEntries(
      ['activate', 'select', 'save'].map((name) => [name, (...args) => handlers.current[name](...args)]),
    )
    scene.current = mountScene(surface.current, { layout, view, on })
    return () => scene.current.dispose()
  }, [])
  useLayoutEffect(() => {
    if (data) scene.current.show(graph)
  }, [graph])
  const resize = (el, height) =>
    change({
      height: Math.max(180, Math.min(height, el.parentElement.parentElement.clientHeight - 120)),
    })
  const missing = data?.warnings.length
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
        <small title={missing ? data.warnings.slice(0, 8).join('\n') : ''} aria-live="polite">
          {note ||
            (data
              ? graph.nodes.length +
                ' sessions' +
                (missing ? ' · Incomplete history: ' + missing + ' relationships unavailable' : '')
              : 'Reading session relationships…')}
        </small>
        <strong>Session Flow</strong>
        <div>
          <button title="Fit all families" onClick={() => scene.current.fit()}>
            Fit
          </button>
          <button title="Refresh native session history" onClick={() => refresh((x) => x + 1)}>
            ↻
          </button>
          <button title={closeTitle} onClick={() => ui.toggle('Session Flow')}>
            ×
          </button>
        </div>
      </div>
      <div
        ref={surface}
        className="flow-canvas"
        role="group"
        aria-busy={busy}
        tabIndex={0}
        aria-label="Session Flow graph"
        title="Scroll to zoom · drag a node to move it · drag space to pan · Space or middle-drag to pan over nodes · arrows to select · Enter to open"
      >
        <canvas aria-hidden="true" />
        {data && !graph.nodes.length && (
          <div>
            <strong>No session relationships yet</strong>
            <br />
            Fork a supported session or resume one with recorded relationships
          </div>
        )}
        <svg aria-hidden="true">
          {[...graph.lineage.parents].map(([child, parent]) => (
            <g key={child} data-parent={parent} data-child={child}>
              <line />
              <path d="M0 0L-6.3 -3.05V3.05Z" />
            </g>
          ))}
        </svg>
        {graph.nodes.map((n) => (
          <button
            key={n.key}
            data-id={n.sessionId}
            data-key={n.key}
            data-live={!!n.running}
            data-star={!n.available ? 'missing' : graph.anchors.has(n.key) ? 'open' : 'saved'}
            aria-current={!!n.running && n.running === tab?.id}
            aria-disabled={!n.available}
            aria-label={describe(n)}
            title={describe(n)}
            onClick={(e) => {
              // The scene handles pointers. This is the keyboard and accessibility path.
              if (!e.detail) activate(n.key)
            }}
          >
            <span>
              {n.title || n.sessionId}
              {n.running ? ' · open' : n.available ? '' : ' · unavailable'}
            </span>
          </button>
        ))}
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
