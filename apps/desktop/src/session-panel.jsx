// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState, useEffect, useRef, useMemo } from 'react'
import { Emblem, providerKey, Tool } from './icons'
import './session-panel.css'

const providers = {
  claude: 'Claude',
  codex: 'Codex',
  opencode: 'OpenCode',
  antigravity: 'Antigravity',
  cline: 'Cline',
  gemini: 'Gemini',
}
function date(ms) {
  const d = new Date(ms),
    pad = (n) => String(n).padStart(2, '0')
  return (
    pad(d.getMonth() + 1) +
    '-' +
    pad(d.getDate()) +
    ' ' +
    pad(d.getHours()) +
    ':' +
    pad(d.getMinutes())
  )
}
function describe(rows) {
  const colors = new Map()
  return rows.map((s) => {
    const folder = s.cwd.split(/[\\/]/).filter(Boolean).at(-1) || s.cwd
    if (!colors.has(s.cwd))
      colors.set(s.cwd, FLOWMUX_PROJECT_COLORS[colors.size % FLOWMUX_PROJECT_COLORS.length])
    const tooltip = [
      providers[providerKey(s.provider)] + ' · ' + s.title,
      s.terminal ? 'Terminal' : s.saved ? 'Chat' : s.summary,
      s.cwd,
      s.sessionId,
    ].join('\n')
    return { ...s, folder, tooltip, stamp: date(s.updated), color: colors.get(s.cwd) }
  })
}
// Both lines are single-line ellipsized. Keep the scroll extent while mounting
// only nearby rows, including enough neighbors for keyboard navigation.
const rowHeight = 53
function SessionList({ rows, current, select, hosted }) {
  const list = useRef(null)
  const [range, update] = useState([0, 20])
  const virtual = rows.length > 80
  React.useLayoutEffect(() => {
    const el = list.current
    el.scrollTop = 0
    if (!virtual) return
    function sync() {
      const start = Math.max(0, Math.floor(el.scrollTop / rowHeight) - 5)
      const end = Math.ceil((el.scrollTop + el.clientHeight) / rowHeight) + 5
      update((prev) => (prev[0] === start && prev[1] === end ? prev : [start, end]))
    }
    sync()
    const observer = new el.ownerDocument.defaultView.ResizeObserver(sync)
    observer.observe(el)
    el.addEventListener('scroll', sync)
    return () => {
      observer.disconnect()
      el.removeEventListener('scroll', sync)
    }
  }, [rows, virtual])
  const start = virtual ? Math.min(range[0], rows.length) : 0
  const end = virtual ? Math.min(range[1], rows.length) : rows.length
  function navigate(e) {
    const step = { ArrowUp: -1, ArrowDown: 1, Home: -Infinity, End: Infinity }[e.key]
    if (step === undefined || !e.target.dataset.sessionId) return
    e.preventDefault()
    const next = Math.max(0, Math.min(rows.length - 1, Number(e.target.dataset.index) + step))
    const el = list.current
    if (virtual && (next < start || next >= end)) {
      el.scrollTop = next * rowHeight
      update([Math.max(0, next - 5), next + 6])
    }
    select(rows[next])
    requestAnimationFrame(() => el.querySelector('[data-index="' + next + '"]')?.focus())
  }
  return (
    <div ref={list} className="session-list" onKeyDown={navigate}>
      {hosted}
      {start > 0 && <div aria-hidden="true" style={{ height: start * rowHeight }} />}
      {rows.slice(start, end).map((s, i) => (
        <button
          style={{ height: rowHeight }}
          data-index={start + i}
          data-session-id={s.sessionId}
          key={s.provider + ':' + s.sessionId}
          title={s.tooltip}
          aria-pressed={s === current}
          onClick={() => select(s)}
        >
          <i style={{ backgroundColor: s.color }} />
          <Emblem name={s.provider} />
          <span>
            <strong>{s.title}</strong>
            <small>
              <span>{s.folder}</span>
              {s.saved && <span>{s.terminal ? 'Terminal' : 'Chat'}</span>}
              <time>{s.stamp}</time>
            </small>
          </span>
        </button>
      ))}
      {end < rows.length && (
        <div aria-hidden="true" style={{ height: (rows.length - end) * rowHeight }} />
      )}
    </div>
  )
}

export function SessionPanel({ ui, tab, hosted }) {
  const [panel] = useState(() => crypto.randomUUID())
  const request = (id, action, params) =>
    window.flowmux.service({ op: 'sessionHistory', panel, id, action, ...params })
  const [pinned, pin] = useState(''),
    [revision, refresh] = useState(0),
    [list, setList] = useState(null)
  const [query, search] = useState(''),
    [selected, select] = useState(null),
    [preview, show] = useState(null)
  const [yolo, allow] = useState(false),
    [busy, setBusy] = useState(false),
    [error, fail] = useState('')
  const focused = providerKey(
    tab.kind.agent || ui.agents.find((x) => x.t.id === tab.id)?.agent.name,
  )
  const provider = pinned || (!ui.w.ssh && Object.hasOwn(providers, focused) ? focused : '')
  // A chosen provider keeps its list and selection while focus moves.
  const source = pinned || tab.id
  const first = useRef(null),
    divider = useRef(null)
  const close = () => ui.toggle('Agent sessions')
  useEffect(() => {
    let live = true
    setList(null)
    select(null)
    show(null)
    fail('')
    allow(false)
    request(tab.id, 'list', { provider })
      .then((result) => {
        if (live) setList({ ...result, source, rows: describe(result.rows) })
      })
      .catch((err) => {
        if (live) setList({ rows: [], error: err.message })
      })
    return () => {
      live = false
      request(tab.id, 'close').catch(() => {})
    }
  }, [provider, source, revision])
  const rows = useMemo(
    () =>
      list?.rows.filter((s) => s.tooltip.toLowerCase().includes(query.trim().toLowerCase())) || [],
    [list, query],
  )
  const current = list?.source === source && rows.includes(selected) ? selected : null
  useEffect(() => {
    show(null)
    fail('')
    allow(false)
    if (!current) return
    let live = true
    request(tab.id, 'preview', { provider: current.provider, sessionId: current.sessionId })
      .then((result) => {
        if (live) {
          show({
            row: current,
            text: [current.title, current.cwd, current.sessionId, '', result.preview].join('\n'),
          })
          if (first.current) first.current.scrollTop = 0
        }
      })
      .catch((err) => {
        if (live) fail(err.message)
      })
    return () => {
      live = false
    }
  }, [current, source])
  const ready = current && preview?.row === current && !busy
  const resumeChat = current?.saved && !current.terminal
  async function open(action) {
    if (!ready) return
    // Two processes must not write one session.
    const running = ui.sessions.find((s) => s.sessionId === current.sessionId &&
      providerKey(s.provider) === providerKey(current.provider))
    if (running) return ui.focusAgent(running.surface)
    setBusy(true)
    fail('')
    try {
      const s = await request(tab.id, action, {
        provider: current.provider,
        sessionId: current.sessionId,
        pane: ui.p.id,
        yolo,
      })
      if (action === 'chat') {
        await ui.resume(s)
        // The session is now listed as a chat.
        refresh((x) => x + 1)
      }
    } catch (err) {
      fail(err.message)
    } finally {
      setBusy(false)
    }
  }
  const total = list?.rows.length
  const status = !list
    ? 'Loading sessions…'
    : list.error
      ? total + ' sessions · Could not load some history: ' + list.error
      : provider
        ? providers[provider] + ' · ' + total + ' sessions · all projects'
        : total
          ? total + ' saved sessions · all projects'
          : 'Select an agent above or focus a local agent tab to browse sessions.'
  function resize(el, y) {
    const rect = el.parentElement.getBoundingClientRect()
    el.parentElement.style.setProperty(
      '--list-size',
      Math.min(rect.height - 158, Math.max(140, y - rect.top)) + 'px',
    )
  }
  return (
    <section
      className="project-panel session-panel"
      onKeyDown={(e) => {
        if (e.key === 'Escape') {
          e.stopPropagation()
          close()
        }
      }}
    >
      <div className="row">
        <strong className="grow">Agent sessions</strong>
        <Tool name="reset" label="Refresh" run={() => refresh((x) => x + 1)} />
        <Tool name="x" label="Close Agent sessions" run={close} />
      </div>
      <div className="session-filters">
        {Object.entries(providers).map(([id, name]) => (
          <button
            key={id}
            aria-label={name + ' sessions'}
            title={name + ' sessions · Click again to follow the focused pane'}
            aria-pressed={pinned === id}
            onClick={() => pin(pinned === id ? '' : id)}
          >
            <Emblem name={id} />
          </button>
        ))}
      </div>
      <small role="status">{status}</small>
      <input
        type="search"
        aria-label="Search sessions, paths, or IDs"
        placeholder="Search sessions, paths, or IDs"
        value={query}
        onChange={(e) => search(e.target.value)}
      />
      <div className="session-split">
        <SessionList
          rows={rows}
          current={current}
          select={select}
          hosted={!provider && !query && hosted}
        />
        <div
          ref={divider}
          role="separator"
          aria-orientation="horizontal"
          aria-label="Resize session preview"
          tabIndex={0}
          onPointerDown={(e) => e.currentTarget.setPointerCapture(e.pointerId)}
          onPointerMove={(e) => {
            if (e.currentTarget.hasPointerCapture(e.pointerId)) resize(e.currentTarget, e.clientY)
          }}
          onKeyDown={(e) => {
            if (['ArrowUp', 'ArrowDown'].includes(e.key)) {
              e.preventDefault()
              resize(
                divider.current,
                divider.current.getBoundingClientRect().top + (e.key === 'ArrowUp' ? -12 : 12),
              )
            }
          }}
        />
        <div ref={first} className="session-preview" tabIndex={0}>
          {current
            ? preview?.row === current
              ? preview.text
              : !error
                ? 'Loading conversation…'
                : ''
            : ''}
        </div>
      </div>
      {error && <small className="warning">{error}</small>}
      <div className="row">
        <button
          className="session-resume grow"
          disabled={!ready}
          onClick={() => open(resumeChat ? 'chat' : 'terminal')}
        >
          {resumeChat ? 'Resume chat' : 'Resume in new tab'}
        </button>
        {!current?.saved && (
          <label title="Skip agent approval prompts for this launch">
            <input
              type="checkbox"
              checked={yolo}
              disabled={!current}
              onChange={(e) => allow(e.target.checked)}
            />{' '}
            YOLO
          </label>
        )}
      </div>
      {!current?.saved && (
        <button
          className="session-chat"
          disabled={!ready || !['codex', 'claude', 'gemini'].includes(current?.provider)}
          onClick={() => open('chat')}
        >
          Open as Chat
        </button>
      )}
    </section>
  )
}
