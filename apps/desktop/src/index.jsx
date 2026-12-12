// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState, useEffect, useLayoutEffect } from 'react'
import { createPortal } from 'react-dom'
import {
  acceptDrop,
  openWindow,
  createWorkspace,
  project,
  commitWindows,
  returnToMain,
  windowLost,
  failedWindowRequest,
} from './windows'
import { createRoot } from 'react-dom/client'
import { Tree, leaves, activeTab, activate } from './panes'
import { syncSessions, receive, focusTerminal, getSession, onNotice } from './terminal'
import { OutputSearch } from './search'
import { Inbox } from './notifications'
import { Agents, presence } from './agents'
import Sidebar from './sidebar'
import { Popup } from './popups'
import { Tool, Icon } from './icons'
import '@fontsource-variable/inter'
import '@fontsource-variable/jetbrains-mono'
import '@fontsource-variable/noto-sans-kr'
import './style.css'

const { send, copy, platform } = window.flowmux
const mac = platform === 'darwin'
if (mac) document.body.className = 'mac'
const sidebar = localStorage.getItem('sidebar')
if (sidebar) document.documentElement.style.setProperty('--side', sidebar)
const extraCreationItems = [['New SSH Workspace'], ['New Agent…'], ['New Team Workspace']]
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
function Desktop() {
  const [layout, setLayout] = useState(null)
  const [request, setRequest] = useState(null)
  const [signals, setSignals] = useState({})
  const [bar, setBar] = useState(() => localStorage.getItem('agentBar') === 'true')
  const [notices, setNotices] = useState([])
  const [error, setError] = useState('')
  useEffect(() => {
    let sequence = 0
    const sources = new Map()
    onNotice((id, message) => {
      const source = sources.get(id)
      if (!source) return
      const notice = {
        ...source,
        id,
        message,
        kind: 'Information',
        time: Date.now(),
        uid: ++sequence,
        read: false,
      }
      setNotices((old) => [notice, ...old].slice(0, 50))
    })
    window.flowmux.start((event) => {
      if (event.bytes || event.written) return receive(event)
      if (event.presence) return setSignals((old) => presence(old, event))
      if (event.error) {
        failedWindowRequest(event.failedWorkspace)
        return setError(event.error)
      }
      if (event.confirmQuit || event.closeWindow) return setRequest(event)
      if (event.lostWindow) {
        windowLost(event.lostWindow)
        setLayout((old) => (old ? { ...old } : old))
        return
      }
      sources.clear()
      for (const w of event.spaces)
        for (const pane of leaves(w.root))
          for (const t of pane.content.surfaces)
            sources.set(t.id, { workspace: w.id, source: w.name + ' / ' + t.title, title: t.title })
      setSignals((old) =>
        Object.keys(old).some((id) => !event.pids[id])
          ? Object.fromEntries(Object.entries(old).filter(([id]) => event.pids[id]))
          : old,
      )
      syncSessions(event.pids)
      setLayout(event)
    })
  }, [])
  useEffect(() => {
    if (!error || !layout) return
    const timeout = setTimeout(() => setError(''), 4500)
    return () => clearTimeout(timeout)
  }, [error, Boolean(layout)])
  const views = React.useMemo(() => (layout ? project(layout) : []), [layout])
  useLayoutEffect(() => {
    if (layout) commitWindows(views)
  }, [views])
  if (!layout) return <p>{error}</p>
  return views.map((view) => {
    const { key, root } = view.target
    const app = (
      <App
        layout={view}
        views={views}
        total={layout.spaces.length}
        signals={signals}
        bar={bar}
        setBar={setBar}
        notices={notices}
        setNotices={setNotices}
        error={error}
        request={request}
      />
    )
    return key ? createPortal(app, root, key) : <React.Fragment key="main">{app}</React.Fragment>
  })
}
function App({ layout, views, total, signals, bar, setBar, notices, setNotices, error, request }) {
  const { key, doc: document } = layout.target
  const newWorkspace = () => createWorkspace(key)
  const creationItems = [['New workspace', newWorkspace], ...extraCreationItems]
  const [popup, setPopup] = useState(null)
  const [toast, setToast] = useState('')
  useEffect(() => {
    if (!toast) return
    const timer = setTimeout(() => setToast(''), 2400)
    return () => clearTimeout(timer)
  }, [toast])
  const [zoom, setZoom] = useState(null)
  const [find, setFind] = useState(null)
  const [review, setReview] = useState(null)
  const [overview, setOverview] = useState(false)
  const { spaces, current } = layout
  const w = spaces.find((x) => x.id === current)
  const panes = w ? leaves(w.root) : [],
    p = panes.find((x) => x.id === w?.focus),
    tab = p && activeTab(p)
  const confirmWindow = () => {
    if (!key) return setPopup(closeAll(total))
    if (spaces.length === 1) return closeWorkspace(w)
    setPopup({
      ...closeAll(spaces.length),
      accept: () => spaces.forEach((x) => send({ op: 'closeWorkspace', workspace: x.id })),
    })
  }
  useEffect(() => {
    if (request && (key ? request.closeWindow === key : request.confirmQuit)) confirmWindow()
  }, [request])
  useLayoutEffect(() => {
    document.title = w ? 'flowmux - ' + w.name : 'Flowmux'
    setZoom((old) => (old === p?.id ? old : null))
    setFind((old) => (old === tab?.id ? old : null))
    setReview((old) => (layout.pids[old] ? old : null))
  }, [layout])
  useLayoutEffect(() => {
    if (!layout?.current) return
    const w = layout.spaces.find((w) => w.id === layout.current)
    if (overview || popup) return
    focusTerminal(leaves(w.root).find((p) => p.id === w.focus).content.active)
  }, [popup, overview, layout?.current, zoom])
  const all = spaces.flatMap((x) =>
    leaves(x.root).flatMap((n) => n.content.surfaces.map((t) => ({ w: x, p: n, t }))),
  )
  const select = (space) => {
    setOverview(false)
    setZoom(null)
    send({ op: 'select', workspace: space.id })
  }
  const menu = (e, items, kind = 'menu') => {
    e.preventDefault()
    const r = e.currentTarget.getBoundingClientRect(),
      atPointer = e.type === 'contextmenu'
    setPopup({
      kind,
      above: atPointer ? 0 : r.top - 3,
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
      ...creationItems,
      ['Change tab name', () => renameWorkspace(x), 'separator'],
      [
        'Change color…',
        () =>
          setPopup({
            kind: 'color',
            title: 'Tab Color',
            action: 'Select',
            value: x.color,
            accept: (color) => send({ op: 'color', workspace: x.id, color }),
          }),
      ],
      ['Close tab', () => closeWorkspace(x), 'separator'],
      ['Close all tabs', confirmWindow],
      [...fileItems(first)[0], 'separator'],
      fileItems(first)[1],
    ])
  }
  const copySession = (t) => {
    // A tab's layout UUID is never the native agent session ID.
    const agent = signals[t.id]
    if (agent?.sessionId) copy(agent.sessionId)
    else setToast(agent ? 'Session ID unavailable' : 'No agent')
  }
  const terminalMenu = (e, pane) => {
    const t = activeTab(pane)
    const term = getSession(t.id)?.term
    if (!term) return
    if (term.modes.mouseTrackingMode !== 'none' && !e.shiftKey) return
    const selection = term.getSelection()
    const actions = tools(pane)
    menu(e, [
      [
        'Copy',
        () => {
          if (selection) copy(selection)
        },
      ],
      [
        'Paste',
        () =>
          requestAnimationFrame(() => {
            if (
              getSession(t.id)?.term === term &&
              term.element?.isConnected &&
              !document.querySelector('dialog[open]')
            ) {
              term.focus()
              window.flowmux.paste()
            }
          }),
      ],
      ['Fork session', null, 'separator'],
      ['View session flow'],
      ['Split Right', actions[1][2]],
      ['Split Down', actions[2][2]],
      ['Copy path', () => copy(t.kind.cwd), 'separator'],
      ['Copy session ID', () => copySession(t)],
      ['Close Pane', () => closePane(pane), 'separator'],
    ])
  }
  const tabMenu = (e, t) => {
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
      ['Copy session ID', () => copySession(t)],
      ...(key ? [['Move to main window', () => returnToMain(t.id, views)]] : []),
      ['Move', targets.length ? targets : null, targets.length ? '›' : ''],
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
    const dest = views.find((view) =>
      view.spaces.some((w) =>
        leaves(w.root).some((p) => p.content.surfaces.some((t) => t.id === id)),
      ),
    )
    activate(id)
    if (dest && dest.target.key !== key) send({ op: 'showWindow', workspace: dest.target.key })
  }
  const unread = notices.filter((n) => !n.read)
  const openNotice = (n) => {
    setNotices((old) => old.map((x) => (x.uid === n.uid ? { ...x, read: true } : x)))
    setPopup(null)
    if (layout.pids[n.id]) jump(n.id)
  }
  const notifications = (e) => menu(e, null, 'notifications')
  const search = () => setPopup({ kind: 'output', title: 'Search all terminals', sources: all })
  const findHere = () => {
    if (review === tab.id) return
    setFind(tab.id)
    requestAnimationFrame(() => document.querySelector('.focused .find-bar input')?.select())
  }
  const palette = () =>
    setPopup({
      kind: 'palette',
      title: 'Command Palette',
      items: [
        ['New Team Workspace'],
        ['New SSH Workspace'],
        ['Open browser', null, 'Ctrl+Shift+B'],
        ['Rename tab', () => renameWorkspace(w)],
        ['Reload config'],
        ['Open unread notification', unread.length ? () => openNotice(unread[0]) : null],
        ['Workspace template: Agent + tests + browser'],
        ...spaces.flatMap((x) => [
          ['Workspace: ' + x.name, () => select(x)],
          ...leaves(x.root).flatMap((n) => {
            const name = x.name + ' / ' + activeTab(n).title
            return [
              ['Pane: ' + name, () => jump(n.content.active)],
              ...n.content.surfaces.map((t) => [
                'Tab: ' + name + ' / ' + t.title,
                () => jump(t.id),
              ]),
            ]
          }),
        ]),
        ['New workspace', newWorkspace, 'Ctrl+N'],
        ['New window', () => openWindow(), 'Ctrl+Shift+N'],
        ['New terminal tab', tools(p)[3][2], 'Ctrl+Shift+T'],
        ['Close tab', () => closeTab(p, tab), 'Alt+W'],
        ['Split pane right', tools(p)[1][2], 'Ctrl+Shift+Page Up'],
        ['Split pane down', tools(p)[2][2], 'Ctrl+Shift+Page Down'],
        ['Toggle pane zoom', tools(p)[0][2], 'Ctrl+Alt+M'],
        ['Copy pane path', () => copy(tab.kind.cwd), 'Ctrl+Shift+K'],
        ['Find in terminal', findHere, 'Ctrl+Shift+F'],
        ['Search all terminals', search, 'Ctrl+Alt+Shift+F'],
        ['Toggle workspace overview', () => setOverview(true), 'Ctrl+Alt+K'],
        ['Open diff review', () => toggleReview(p), 'Ctrl+Alt+E'],
      ],
    })
  const ui = {
    document,
    positions: layout.positions,
    newWindow: () => openWindow(),
    agents: all.filter(({ t }) => signals[t.id]).map((x) => ({ ...x, agent: signals[x.t.id] })),
    bar,
    toggleBar: () => {
      localStorage.setItem('agentBar', String(!bar))
      setBar(!bar)
    },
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
    terminalMenu,
    tabMenu,
    workspaceMenu,
    toggleReview,
    newWorkspace,
    search,
    find,
    findHere,
    closeFind: () => setFind(null),
    notifications,
    notices: unread,
    creationItems,
    jump,
    quit: confirmWindow,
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
        <header>{w ? 'flowmux - ' + w.name : 'Flowmux'}</header>
        <div className="stage">
          {w ? (
            <Tree node={panes.find((node) => node.id === zoom) ?? w.root} ui={ui} />
          ) : (
            <div
              className="empty-workspaces"
              onDragOver={(e) => {
                if (e.dataTransfer.types.includes('application/x-flowmux-tab')) {
                  e.preventDefault()
                  e.dataTransfer.dropEffect = 'move'
                }
              }}
              onDrop={(e) => {
                const id = e.dataTransfer.getData('application/x-flowmux-tab')
                if (!id) return
                e.preventDefault()
                acceptDrop(id)
                returnToMain(id, views)
              }}
            >
              <Icon name="term" />
              <h2>Flowmux</h2>
              <span>No workspaces yet</span>
            </div>
          )}
        </div>
        {bar && ui.agents.length > 0 && <Agents ui={ui} bar />}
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
      {popup && (
        <Popup key={popup.kind} model={popup} close={() => setPopup(null)}>
          {popup.kind === 'output' ? (
            <OutputSearch sources={popup.sources} jump={jump} close={() => setPopup(null)} />
          ) : popup.kind === 'notifications' ? (
            <Inbox items={notices} spaces={spaces} update={setNotices} open={openNotice} />
          ) : null}
        </Popup>
      )}
      {(error || toast) && <div role="alert">{error || toast}</div>}
    </>
  )
}
function Keyboard({ ui, tab, palette, overview, reset, rename }) {
  useLayoutEffect(() => {
    const { p, w, spaces, document } = ui
    function key(e) {
      if (ui.popup || e.isComposing) return
      const k = e.key.toLowerCase(),
        cmd = mac ? e.metaKey : e.ctrlKey
      if (!p) {
        if (cmd && k === 'n') {
          e.preventDefault()
          if (e.shiftKey) ui.newWindow()
          else ui.newWorkspace()
        }
        return
      }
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
      else if (e.ctrlKey && e.shiftKey && k === 'f') run = ui.findHere
      else if (e.ctrlKey && k === 'tab')
        run = () =>
          ui.select(
            spaces[(spaces.indexOf(w) + (e.shiftKey ? -1 : 1) + spaces.length) % spaces.length],
          )
      else if (cmd && e.shiftKey) {
        run = {
          n: ui.newWindow,
          p: palette,
          w: ui.quit,
          k: () => copy(tab.kind.cwd),
          t: tools[3][2],
          pageup: tools[1][2],
          pagedown: tools[2][2],
        }[k]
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
// xterm measures a cell once at open. Make sure this uses the bundled font.
Promise.allSettled([
  document.fonts.load('14px "JetBrains Mono Variable"', 'W'),
  document.fonts.load('13px "Inter Variable"', 'Flowmux'),
]).then(() => createRoot(document.getElementById('root')).render(<Desktop />))
