// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState, useEffect, useLayoutEffect } from 'react'
import { createRoot } from 'react-dom/client'
import { Tree, leaves, activeTab, activate } from './panes'
import { syncSessions, receive, focusTerminal, getSession, onNotice } from './terminal'
import Sidebar from './sidebar'
import { Popup } from './popups'
import { Tool } from './icons'
import './style.css'

const { send, copy, platform } = window.flowmux
const mac = platform === 'darwin'
if (mac) document.body.className = 'mac'
const sidebar = localStorage.getItem('sidebar')
if (sidebar) document.documentElement.style.setProperty('--side', sidebar)
const newWorkspace = () => send({ op: 'workspace' })
const closeAll = (count) => ({
  kind: 'alert',
  title: 'Close all tabs?',
  body: 'This will close all ' + count + ' workspaces and stop their tabs.',
  action: 'Close all',
  destructive: true,
  accept: () => send({ op: 'quit' }),
})
const fileItems = (t) => [
  ['Show in folder', () => send({ op: 'reveal', id: t.id })],
  ['Copy path', () => copy(t.kind.cwd)],
]
function App() {
  const [layout, setLayout] = useState(null)
  const [popup, setPopup] = useState(null)
  const [zoom, setZoom] = useState(null)
  const [review, setReview] = useState(null)
  const [overview, setOverview] = useState(false)
  const [notices, setNotices] = useState([])
  const [error, setError] = useState('')
  useEffect(() => {
    let count = 0
    onNotice((id, message) => setNotices((old) => [{ id, message }, ...old].slice(0, 50)))
    window.flowmux.start((event) => {
      if (event.bytes || event.written) return receive(event)
      if (event.error) return setError(event.error)
      if (event.confirmQuit) return setPopup(closeAll(count))
      count = event.spaces.length
      syncSessions(event.pids)
      setLayout(event)
      setZoom((old) =>
        event.spaces.find((x) => x.id === event.current)?.focus === old ? old : null,
      )
      setReview((old) => (event.pids[old] ? old : null))
    })
  }, [])
  useEffect(() => {
    if (!error || !layout) return
    const timeout = setTimeout(() => setError(''), 4500)
    return () => clearTimeout(timeout)
  }, [error, layout])
  useLayoutEffect(() => {
    if (!layout?.current) return
    const w = layout.spaces.find((w) => w.id === layout.current)
    if (overview || popup) return
    focusTerminal(leaves(w.root).find((p) => p.id === w.focus).content.active)
  }, [popup, overview, layout?.current, zoom])
  if (!layout?.current) return <p>{error}</p>
  const { spaces, current } = layout
  const w = spaces.find((x) => x.id === current)
  const panes = leaves(w.root),
    p = panes.find((x) => x.id === w.focus),
    tab = activeTab(p)
  const all = spaces.flatMap((x) =>
    leaves(x.root).flatMap((n) => n.content.surfaces.map((t) => ({ w: x, p: n, t }))),
  )
  const select = (space) => {
    setOverview(false)
    setZoom(null)
    send({ op: 'select', workspace: space.id })
  }
  const menu = (e, items) => {
    e.preventDefault()
    const r = e.currentTarget.getBoundingClientRect(),
      atPointer = e.type === 'contextmenu'
    setPopup({
      kind: 'menu',
      x: atPointer ? e.clientX : r.left,
      y: atPointer ? e.clientY : r.bottom + 3,
      items,
    })
  }
  const closeWorkspace = (x) =>
    setPopup({
      kind: 'alert',
      title: 'Close workspace?',
      body: 'This will close “' + x.name + '” and stop its tabs.',
      action: 'Close',
      destructive: true,
      accept: () => send({ op: 'closeWorkspace', workspace: x.id }),
    })
  const closePane = (node) => {
    if (panes.length === 1) return closeWorkspace(w)
    setPopup({
      kind: 'alert',
      title: 'Close Pane?',
      body: 'This will close this pane and stop its tabs.',
      destructive: true,
      action: 'Close',
      accept: () => send({ op: 'closePane', pane: node.id }),
    })
  }
  const closeTab = (node, t) => {
    const last = node.content.surfaces.length === 1
    if (last && panes.length === 1) return closeWorkspace(w)
    setPopup({
      kind: 'alert',
      title: 'Close tab?',
      body:
        'This will close “' +
        t.title +
        '”' +
        (last
          ? ', stop its running process, and remove this pane.'
          : ' and stop its running process.'),
      action: 'Close',
      destructive: true,
      accept: () => send({ op: 'close', id: t.id }),
    })
  }
  const renameWorkspace = (x) =>
    setPopup({
      kind: 'edit',
      title: 'Rename Tab',
      body: 'Leave empty and click OK to return to automatic mode.',
      value: x.name,
      accept: (name) => send({ op: 'name', workspace: x.id, name }),
    })
  const renameTab = (t) =>
    setPopup({
      kind: 'edit',
      title: 'Rename Pane Tab',
      value: t.title,
      accept: (title) => send({ op: 'rename', id: t.id, title }),
    })
  const workspaceMenu = (e, x) => {
    const first = activeTab(leaves(x.root).find((p) => p.id === x.focus))
    menu(e, [
      ['Change tab name', () => renameWorkspace(x)],
      [
        'Change color…',
        () =>
          setPopup({
            kind: 'color',
            title: 'Change color',
            value: x.color,
            accept: (color) => send({ op: 'color', workspace: x.id, color }),
          }),
      ],
      ['Close tab', () => closeWorkspace(x)],
      ['Close all tabs', () => setPopup(closeAll(spaces.length))],
      ...fileItems(first),
    ])
  }
  const tabMenu = (e, t) => {
    const r = e.currentTarget.getBoundingClientRect()
    const targets = spaces.flatMap((x, i) =>
      x.id === current
        ? []
        : [
            [
              String(i + 1) + '. ' + x.name,
              () =>
                send({
                  op: 'move',
                  id: t.id,
                  pane: x.focus,
                  index: leaves(x.root).find((n) => n.id === x.focus).content.surfaces.length,
                }),
            ],
          ],
    )
    menu(e, [
      ...fileItems(t),
      ['Copy session ID', () => copy(t.id)],
      [
        'Move',
        targets.length
          ? () => setPopup({ kind: 'menu', x: r.left, y: r.bottom, items: targets })
          : null,
        '›',
      ],
    ])
  }
  const toggleReview = (node) =>
    setReview((old) => (old === node.content.active ? null : node.content.active))
  const tools = (node) => [
    [
      zoom ? 'Restore pane' : 'Maximize pane',
      zoom ? 'restore' : 'focus',
      () => {
        if (node.id !== w.focus) activate(node.content.active)
        setZoom(zoom ? null : node.id)
      },
    ],
    ['Split right', 'split', () => send({ op: 'split', pane: node.id, direction: 'vertical' })],
    ['Split down', 'vsplit', () => send({ op: 'split', pane: node.id, direction: 'horizontal' })],
    ['Add tab', 'newtab', () => send({ op: 'new', pane: node.id })],
    ['Add chat', 'chat'],
    ['Add browser tab', 'web'],
  ]
  const jump = (id) => {
    setZoom(null)
    setReview(null)
    activate(id)
  }
  const notifications = (e) =>
    menu(
      e,
      notices.length
        ? notices.map((n, i) => [
            n.message,
            () => {
              if (layout.pids[n.id]) jump(n.id)
              setNotices((old) => old.filter((x) => x !== n))
            },
          ])
        : [['No notifications']],
    )
  const search = () =>
    setPopup({
      kind: 'palette',
      title: 'Search all terminals',
      placeholder: 'Search all terminals',
      search: (q) => {
        const result = []
        if (!q) return result
        const needle = q.toLowerCase()
        for (const { w, t } of all) {
          const b = getSession(t.id)?.term.buffer.active
          if (!b) continue
          for (let i = b.length - 1; i >= 0 && result.length < 100; i--) {
            const line = b.getLine(i)?.translateToString(true)
            if (line?.toLowerCase().includes(needle))
              result.push([
                w.name + ' · ' + line,
                () => {
                  jump(t.id)
                  getSession(t.id)?.term.scrollToLine(i)
                },
              ])
          }
        }
        return result
      },
    })
  const palette = () =>
    setPopup({
      kind: 'palette',
      title: 'Command Palette',
      items: [
        ['New Team Workspace'],
        ['New SSH Workspace'],
        ['Open browser'],
        ['Rename tab', () => renameWorkspace(w)],
        ['Reload config'],
        ['Open unread notification', notices.length ? () => jump(notices[0].id) : null],
        ...spaces.map((x, i) => [i + 1 + '. ' + x.name, () => select(x)]),
        ...all.map(({ t, w }) => [t.title + ' · ' + w.name, () => jump(t.id)]),
      ],
    })
  const ui = {
    w,
    p,
    spaces,
    popup,
    review,
    zoom,
    tools,
    menu,
    closeWorkspace,
    closePane,
    closeTab,
    select,
    renameTab,
    tabMenu,
    workspaceMenu,
    toggleReview,
    newWorkspace,
    search,
    notifications,
    notices,
    leaveReview: () => setReview(null),
    overview: () => setOverview(true),
  }
  return (
    <>
      <Keyboard
        ui={ui}
        palette={palette}
        tab={tab}
        overview={overview}
        reset={() => setOverview(false)}
        rename={() => renameWorkspace(w)}
      />
      <Sidebar ui={ui} />
      <main>
        <header>Flowmux - {w.name}</header>
        <div className="stage">
          <Tree node={panes.find((node) => node.id === zoom) ?? w.root} ui={ui} />
        </div>
      </main>
      {overview && (
        <div className="overview">
          <h2>Workspaces</h2>
          <Tool name="x" label="Close" run={() => setOverview(false)} />
          <div>
            {spaces.map((x) => (
              <button key={x.id} style={{ borderColor: x.color }} onClick={() => select(x)}>
                {x.name}
                <small>
                  {leaves(x.root)
                    .map((n) => activeTab(n).title)
                    .join(' · ')}
                </small>
              </button>
            ))}
          </div>
        </div>
      )}
      {popup && <Popup key={popup.kind} model={popup} close={() => setPopup(null)} />}
      {error && <div role="alert">{error}</div>}
    </>
  )
}
function Keyboard({ ui, tab, palette, overview, reset, rename }) {
  useLayoutEffect(() => {
    const { p, w, spaces } = ui
    function key(e) {
      if (ui.popup || e.isComposing) return
      const k = e.key.toLowerCase(),
        cmd = mac ? e.metaKey : e.ctrlKey
      const tabs = p.content.surfaces
      const tools = ui.tools(p)
      let run
      if (overview) {
        if (k === 'escape') run = reset
        else return
      } else if (e.ctrlKey && e.altKey)
        run = {
          m: tools[0][2],
          k: ui.overview,
          e: () => ui.toggleReview(p),
          r: rename,
          f: e.shiftKey ? ui.search : null,
        }[k]
      else if (e.ctrlKey && k === 'tab')
        run = () =>
          ui.select(
            spaces[(spaces.indexOf(w) + (e.shiftKey ? -1 : 1) + spaces.length) % spaces.length],
          )
      else if (cmd && e.shiftKey) {
        run = { p: palette, t: tools[3][2], pageup: tools[1][2], pagedown: tools[2][2] }[k]
        if (k === 'arrowleft' || k === 'arrowright')
          run = () =>
            activate(
              tabs[(tabs.indexOf(tab) + (k === 'arrowleft' ? -1 : 1) + tabs.length) % tabs.length]
                .id,
            )
      } else if (cmd && k === 'n') run = ui.newWorkspace
      else if (e.altKey && k === 'w') run = () => ui.closeTab(p, tab)
      else if (e.altKey && spaces[Number(k) - 1]) run = () => ui.select(spaces[Number(k) - 1])
      else if (e.altKey && k.startsWith('arrow')) {
        const rect = (id) =>
          document.querySelector('[data-pane="' + id + '"]').getBoundingClientRect()
        const here = rect(p.id)
        const target = leaves(w.root)
          .filter((x) => x !== p && !ui.zoom)
          .map((x) => {
            const r = rect(x.id)
            const dx = r.x + r.width / 2 - here.x - here.width / 2,
              dy = r.y + r.height / 2 - here.y - here.height / 2
            const dist = { arrowleft: -dx, arrowright: dx, arrowup: -dy, arrowdown: dy }[k]
            return {
              x,
              dist,
              score:
                Math.hypot(dx, dy) +
                (k === 'arrowleft' || k === 'arrowright' ? Math.abs(dy) : Math.abs(dx)),
            }
          })
          .filter((y) => y.dist > 1)
          .sort((a, b) => a.score - b.score)[0]
        if (target) run = () => activate(target.x.content.active)
      }
      if (run) {
        e.preventDefault()
        e.stopImmediatePropagation()
        run()
      }
    }
    document.addEventListener('keydown', key, true)
    return () => document.removeEventListener('keydown', key, true)
  })
  return null
}
createRoot(document.getElementById('root')).render(<App />)
