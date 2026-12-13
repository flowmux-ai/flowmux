// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState, useEffect, useLayoutEffect } from 'react'
import { createPortal } from 'react-dom'
import {
  acceptDrop,
  openWindow,
  createWorkspace,
  launchWorkspace,
  project,
  commitWindows,
  returnToMain,
  windowLost,
  failedWindowRequest,
} from './windows'
import { createRoot } from 'react-dom/client'
import { Tree, leaves, activeTab, activate } from './panes'
import {
  syncSessions,
  terminalRequest,
  receive,
  focusTerminal,
  getSession,
  onNotice,
} from './terminal'
import { OutputSearch } from './search'
import { Inbox } from './notifications'
import { SessionFlow } from './flow'
import { Office } from './office'
import { Agents, presence } from './agents'
import Sidebar from './sidebar'
import { Bookmarks, Downloads, browserUrl } from './surfaces'
import { Popup } from './popups'
import { Tool, Icon, KeyHints } from './icons'
import '@fontsource-variable/inter'
import '@fontsource-variable/jetbrains-mono'
import '@fontsource-variable/noto-sans-kr'
import { focusColor, focusOpacity, lightTheme, palette as terminalPalette } from './themes'
import { Options, shortcut, hints } from './options'
import { AgentPicker, Panel, People } from './panels'
import {
  viewEvent,
  thread,
  pruneViews,
  finishEditors,
  editorEvent,
  insertSnippet,
} from './surfaces'
import { configure, snapshot, notice } from './terminal'
import './style.css'
import './desktop.css'

const { send, copy, platform } = window.flowmux
const mac = platform === 'darwin'
if (mac) document.body.className = 'mac'
const sidebar = localStorage.getItem('sidebar')
if (sidebar) document.documentElement.style.setProperty('--side', sidebar)

const closeAll = (count) => ({
  kind: 'alert',
  title: 'Close all tabs?',
  body:
    'Close all stops all tabs in ' +
    count +
    ' workspaces. Keep running leaves the sessions in Background. Open Flowmux again to return.',
  keep: () => send({ op: 'keepRunning' }),
  action: 'Close all',
  destructive: true,
  accept: () => send({ op: 'quit', history: snapshot() }),
})
const fileItems = (t) => [
  ['Show in folder', () => send({ op: 'reveal', id: t.id })],
  ['Copy path', () => copy(t.kind.cwd)],
]
function focusDirection(document, w, p, direction) {
  const rect = (id) => document.querySelector('[data-pane="' + id + '"]')?.getBoundingClientRect()
  const here = rect(p.id)
  if (!here) return
  const target = leaves(w.root)
    .filter((x) => x !== p && rect(x.id))
    .map((x) => {
      const r = rect(x.id)
      const dx = r.x + r.width / 2 - here.x - here.width / 2,
        dy = r.y + r.height / 2 - here.y - here.height / 2
      const dist = { left: -dx, right: dx, up: -dy, down: dy }[direction]
      return {
        x,
        dist,
        score:
          Math.hypot(dx, dy) +
          (['left', 'right'].includes(direction) ? Math.abs(dy) : Math.abs(dx)),
      }
    })
    .filter((y) => y.dist > 1)
    .sort((a, b) => a.score - b.score)[0]
  if (target) activate(target.x.content.active)
}
function Desktop() {
  const [options, setOptions] = useState({})
  const [layout, setLayout] = useState(null)
  const [pageDialogs, setPageDialogs] = useState({})
  const [suspended, suspend] = useState(false)
  const [request, setRequest] = useState(null)
  const [signals, setSignals] = useState({})
  const [teamTasks, setTeamTasks] = useState({ agents: {}, jobs: [] })
  const [bar, setBar] = useState(() => localStorage.getItem('agentBar') === 'true')
  const [notices, setNotices] = useState([])
  const [error, setError] = useState('')
  useEffect(() => {
    let history = {}
    let sequence = 0
    const sources = new Map()
    onNotice((id, message) => {
      const source = sources.get(id)
      if (!source) return
      send({ op: 'notify', id, message })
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
      if (typeof event.suspended === 'boolean') {
        suspend(event.suspended)
        return
      }
      if (event.history) {
        history = event.history
        for (const s of event.sessions || [])
          if (s.surface) viewEvent({ chat: s.surface, sessionId: s.sessionId })
        return
      }
      if (event.settings) {
        setOptions(event.settings)
        configure(event.settings)
        if (typeof event.settings.agent_bar_mode === 'boolean')
          setBar(event.settings.agent_bar_mode)
        return
      }
      if (event.teamTasks) return setTeamTasks(event.teamTasks)
      if (event.focusSurface) {
        send({ op: 'activate', id: event.focusSurface })
        return
      }
      if (event.notice) return notice(event.notice, event.message)
      if (event.browser && event.pageDialog !== undefined) {
        setPageDialogs((old) => {
          const next = { ...old }
          if (event.pageDialog) next[event.browser] = event.pageDialog
          else delete next[event.browser]
          return next
        })
        return
      }
      if (event.chat || event.browser) {
        viewEvent(event)
        if (event.approval !== undefined) {
          setSignals((old) =>
            presence(old, {
              presence: event.chat,
              name: event.name,
              status: event.approval ? 'blocked' : 'working',
            }),
          )
          if (event.approval) notice(event.chat, event.approval.title)
        }
        if (event.chat && event.status) {
          setSignals((old) => presence(old, { ...event, presence: event.chat }))
          if (event.status !== 'working' && event.status !== 'idle')
            notice(event.chat, event.error || event.name + ' · 응답 완료')
        }
        return
      }
      if (event.editor) return editorEvent(event)
      if (event.expireClose)
        return window.dispatchEvent(new CustomEvent('expire-close', { detail: event.expireClose }))
      if (event.checkClose) {
        const message = new CustomEvent('cli-close', { detail: event.checkClose, cancelable: true })
        if (window.dispatchEvent(message))
          send({
            op: 'confirmCliClose',
            request: event.checkClose.request,
            failure: 'No such pane',
          })
        return
      }
      if (event.terminal) return terminalRequest(event.terminal)
      if (event.bytes || event.written) return receive(event)
      if (event.presence)
        return setSignals((old) =>
          event.process &&
          !old[event.presence]?.sessionId &&
          event.sessionId === undefined &&
          old[event.presence]?.name === event.name
            ? old
            : presence(old, event),
        )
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
      const ids = new Set(sources.keys())
      pruneViews(ids)
      setPageDialogs((old) =>
        Object.keys(old).some((id) => !ids.has(id))
          ? Object.fromEntries(Object.entries(old).filter(([id]) => ids.has(id)))
          : old,
      )
      setSignals((old) =>
        Object.keys(old).some((id) => !ids.has(id))
          ? Object.fromEntries(Object.entries(old).filter(([id]) => ids.has(id)))
          : old,
      )
      syncSessions(event.pids, history)
      history = {}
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
  const labels = React.useMemo(() => hints(options), [options])
  if (!layout) return <p>{error}</p>
  return views.map((view) => {
    const { key, root } = view.target
    const app = (
      <KeyHints.Provider value={labels}>
        <App
          options={options}
          layout={view}
          pageDialogs={pageDialogs}
          suspended={suspended}
          views={views}
          total={layout.spaces.length}
          signals={signals}
          teamTasks={teamTasks}
          bar={bar}
          setBar={setBar}
          notices={notices}
          setNotices={setNotices}
          error={error}
          request={request}
        />
      </KeyHints.Provider>
    )
    return key ? createPortal(app, root, key) : <React.Fragment key="main">{app}</React.Fragment>
  })
}
function App({
  pageDialogs,
  options,
  layout,
  views,
  suspended,
  total,
  signals,
  teamTasks,
  bar,
  setBar,
  notices,
  setNotices,
  error,
  request,
}) {
  const labels = React.useContext(KeyHints)
  const { key, doc: document } = layout.target
  const newWorkspace = () => createWorkspace(key)
  const launch = (params) => launchWorkspace(key, params)
  const [panels, setPanels] = useState([])
  const toggle = (name) =>
    setPanels((old) => (old.includes(name) ? old.filter((x) => x !== name) : [...old, name]))
  const ask = (title, value, accept) => setPopup({ kind: 'edit', title, value, accept })
  const confirm = (title, body, accept) =>
    setPopup({ kind: 'alert', title, body, accept, action: 'Remove', destructive: true })
  const show = (name) =>
    setPopup({ kind: name === 'AgentOffice' ? 'office' : 'feature', title: name })
  const newAgent = () =>
    setPopup({
      kind: 'agent',
      title: 'New Agent',
      open: (program) => launch({ program, cwd: tab?.kind.cwd }),
    })
  const ssh = () =>
    ask('New SSH Workspace', '', (host) => launch({ program: 'ssh:' + host.trim() }))
  const newTeam = () => launch({ team: true, cwd: tab?.kind.cwd })
  const creationItems = [
    ['New workspace', newWorkspace],
    ['New SSH Workspace', ssh],
    ['New Agent…', newAgent],
    ['New Team Workspace', newTeam],
  ]
  useLayoutEffect(() => {
    const root = document.documentElement
    root.classList.toggle('light', lightTheme(options))
    const opacity = focusOpacity(options)
    root.style.setProperty(
      '--pane-focus',
      focusColor(options) +
        Math.round((opacity * 255) / 100)
          .toString(16)
          .padStart(2, '0'),
    )
    root.style.setProperty('--term-bg', terminalPalette(options).background)
    root.style.setProperty(
      '--map-width',
      (options.terminal_minimap_enabled === false ? 0 : (options.terminal_minimap_width ?? 40)) +
        'px',
    )
    root.style.setProperty('--map-alpha', (options.terminal_minimap_opacity ?? 50) / 100)
  }, [options, document])
  const [overlay, setPopup] = useState(null)
  const menuFocus = React.useRef(null)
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
  const windowTitle = tab?.title?.trim() ? 'flowmux - ' + tab.title.trim() : 'Flowmux'
  // A hidden tab must never cover another workspace. Keep this dialog
  // queued while another popup, review, or application close sheet is open.
  const dialogTab =
    !overlay &&
    !suspended &&
    !overview &&
    panes.find(
      (n) =>
        (!zoom || n.id === zoom) && review !== n.content.active && pageDialogs[n.content.active],
    )?.content.active
  const page = pageDialogs[dialogTab]
  const pagePopup = React.useMemo(() => {
    if (!page) return null
    const respond = (op, text) =>
      window.flowmux
        .service({
          op: 'browser',
          window: key,
          id: dialogTab,
          action: 'answerDialog',
          answer: { op, id: page.id, text },
        })
        .catch((e) => setToast(e.message))
    return {
      kind: 'page-dialog',
      title: page.heading,
      body: page.message,
      value: page.kind === 'prompt' ? page.default_text : undefined,
      primary: page.kind !== 'prompt',
      alert: page.kind === 'alert',
      accept: (text) => respond('accept', text),
      cancel: () => respond('dismiss'),
    }
  }, [page, dialogTab, key])
  const popup = overlay || pagePopup
  const recentPanes = React.useRef([])
  useLayoutEffect(() => {
    if (!p) return
    recentPanes.current = [p.id, ...recentPanes.current.filter((id) => id !== p.id)].slice(0, 128)
  }, [p?.id])
  const workspaceTabs = (spaces) =>
    spaces.flatMap((x) => leaves(x.root).flatMap((p) => p.content.surfaces))
  const protectEditors =
    (tabs, close, pending) =>
    async (choice = 'check') => {
      try {
        const files = await finishEditors(tabs, choice)
        if (pending && pending !== externalClose.current) return
        if (!files.length) return close()
        const body =
          files.length === 1
            ? '“' + files[0] + '” has unsaved changes.'
            : files.length +
              ' files have unsaved changes.\n\n' +
              files
                .slice(0, 8)
                .map((path) => '• ' + path)
                .join('\n') +
              (files.length > 8 ? '\n• … and ' + (files.length - 8) + ' more' : '')
        setPopup({
          kind: 'alert',
          title: 'Save changes before closing?',
          body,
          primary: true,
          action: 'Save',
          pending,
          accept: () => protectEditors(tabs, close, pending)('save'),
          discard: () => protectEditors(tabs, close, pending)('discard'),
        })
      } catch (e) {
        pending?.finish(e.message)
        setToast(e.message)
      }
    }
  const externalClose = React.useRef(null)
  useLayoutEffect(() => {
    const check = (e) => {
      const { pane, expected, request } = e.detail
      const node = [...spaces, ...layout.background]
        .flatMap((w) => leaves(w.root))
        .find((p) => p.id === pane)
      if (!node || e.defaultPrevented) return
      e.preventDefault()
      const reply = (failure) => send({ op: 'confirmCliClose', request, failure })
      const tabs = node.content.surfaces.filter((t) => expected.includes(t.id))
      if (tabs.length !== expected.length || popup || suspended || externalClose.current)
        return reply('The desktop is busy or the pane changed')
      const pending = {
        request,
        finish(failure) {
          if (externalClose.current !== pending) return
          externalClose.current = null
          reply(failure)
        },
      }
      externalClose.current = pending
      const proceed = () => protectEditors(tabs, () => pending.finish(), pending)()
      const busy = tabs.find(
        (t) =>
          t.kind.type === 'chat' &&
          (thread(t.id)?.status === 'working' ||
            thread(t.id)?.draft ||
            thread(t.id)?.queue.length ||
            thread(t.id)?.recovered?.length ||
            thread(t.id)?.files.length),
      )
      if (busy)
        setPopup({
          kind: 'alert',
          pending,
          title: e.detail.surface ? 'Close chat tab?' : 'Close Pane?',
          body: e.detail.surface
            ? 'This will close “' + busy.title + '” and stop its running process.'
            : 'This will close all tabs in this pane, including “' +
              busy.title +
              '”, and stop their running processes.',
          action: 'Close',
          destructive: true,
          accept: proceed,
        })
      else proceed()
    }
    const expire = (e) => {
      if (externalClose.current?.request !== e.detail) return
      externalClose.current = null
      setPopup((old) => (old?.pending?.request === e.detail ? null : old))
    }
    window.addEventListener('cli-close', check)
    window.addEventListener('expire-close', expire)
    return () => {
      window.removeEventListener('cli-close', check)
      window.removeEventListener('expire-close', expire)
    }
  })
  useLayoutEffect(() => () => externalClose.current?.finish('Window closed'), [])
  const confirmWindow = () => {
    if (!key) {
      const model = closeAll(total)
      const tabs = workspaceTabs([...new Set(views.flatMap((v) => [...v.spaces, ...v.background]))])
      model.accept = protectEditors(tabs, model.accept)
      return setPopup(model)
    }
    if (spaces.length === 1) return closeWorkspace(w)
    setPopup({
      ...closeAll(spaces.length),
      keep: () => spaces.forEach((x) => send({ op: 'backgroundWorkspace', workspace: x.id })),
      accept: protectEditors(workspaceTabs(spaces), () =>
        spaces.forEach((x) => send({ op: 'closeWorkspace', workspace: x.id })),
      ),
    })
  }
  useEffect(() => {
    if (request && (key ? request.closeWindow === key : request.confirmQuit)) confirmWindow()
  }, [request])
  useLayoutEffect(() => {
    document.title = windowTitle
    for (const id of running) if (!layout.pids[id]) running.delete(id)
    setZoom((old) => (old === p?.id ? old : null))
    setFind((old) => (old === tab?.id ? old : null))
    setReview((old) => (all.some((x) => x.t.id === old) ? old : null))
  }, [layout])
  useLayoutEffect(() => {
    const previous = menuFocus.current
    menuFocus.current = null
    if (!layout?.current) return
    const w = layout.spaces.find((w) => w.id === layout.current)
    if (overview || popup || suspended) return
    // Pane effects focus xterm after dismissal. Escape should leave keyboard
    // navigation at the control that had focus when the menu opened.
    if (previous?.isConnected && previous !== document.body) {
      previous.focus({ preventScroll: true })
      if (document.activeElement === previous) return
    }
    focusTerminal(leaves(w.root).find((p) => p.id === w.focus).content.active)
  }, [popup, overview, layout?.current, zoom, suspended])
  const all = [...spaces, ...layout.background].flatMap((x) =>
    leaves(x.root).flatMap((n) => n.content.surfaces.map((t) => ({ w: x, p: n, t }))),
  )
  const running = React.useRef(new Set()).current
  const pendingChat = React.useRef(null)
  useLayoutEffect(() => {
    const pending = pendingChat.current
    if (
      pending &&
      tab?.kind.type === 'chat' &&
      tab.kind.agent === pending.provider &&
      !pending.known.has(tab.id)
    ) {
      viewEvent({
        chat: tab.id,
        sessionId: pending.sessionId,
        draft: pending.draft,
        preferences: pending.preferences,
      })
      pendingChat.current = null
    }
  }, [tab])
  useEffect(() => {
    const update = ({ detail }) => {
      if (detail.running) running.add(detail.id)
      else running.delete(detail.id)
    }
    window.addEventListener('shell-state', update)
    return () => window.removeEventListener('shell-state', update)
  }, [])
  const warning = (t) =>
    running.has(t.id) || signals[t.id]?.status === 'working' ? ' A command is running.' : ''
  const select = (space) => {
    setOverview(false)
    setZoom(null)
    send({ op: 'select', workspace: space.id })
  }
  const menu = (e, items, kind = 'menu', browser) => {
    e.preventDefault()
    const r = e.currentTarget.getBoundingClientRect(),
      atPointer = e.type === 'contextmenu'
    setPopup({
      kind,
      browser,
      previousFocus: kind === 'menu' ? document.activeElement : null,
      above: atPointer ? 0 : r.top - 3,
      x: atPointer ? e.clientX : r.left,
      y: atPointer ? e.clientY : r.bottom + 3,
      items,
    })
  }
  const closeWorkspace = (x) => {
    const sessions = leaves(x.root).flatMap((n) => n.content.surfaces)
    const keep = sessions.filter((t) => ['terminal', 'chat'].includes(t.kind.type))
    setPopup({
      keep: keep.length ? () => send({ op: 'backgroundWorkspace', workspace: x.id }) : null,
      kind: 'alert',
      title: 'Close workspace?',
      body:
        'This will close “' +
        x.name +
        '” and stop its tabs.' +
        (keep.length ? ' Choose Keep running to reopen the workspace from Agents.' : '') +
        (all
          .filter((a) => a.w === x)
          .map((a) => warning(a.t))
          .find(Boolean) || ''),
      action: 'Close',
      destructive: true,
      accept: protectEditors(sessions, () => send({ op: 'closeWorkspace', workspace: x.id })),
    })
  }
  const closePane = (node) => {
    if (panes.length === 1) return closeWorkspace(w)
    const parkable = node.content.surfaces.every((t) => ['terminal', 'chat'].includes(t.kind.type))
    setPopup({
      kind: 'alert',
      title: 'Close Pane?',
      keep: parkable
        ? () => node.content.surfaces.forEach((t) => send({ op: 'background', id: t.id }))
        : null,
      body:
        'This will close this pane and stop its tabs.' +
        (node.content.surfaces.map(warning).find(Boolean) || '') +
        (parkable ? ' Choose Keep running to reopen tabs from Agents.' : ''),
      destructive: true,
      action: 'Close',
      accept: protectEditors(node.content.surfaces, () => send({ op: 'closePane', pane: node.id })),
    })
  }
  const closeTab = (node, t) => {
    const last = node.content.surfaces.length === 1
    const chat = t.kind.type === 'chat'
    const canKeep = chat || t.kind.type === 'terminal'
    if (last && panes.length === 1) return closeWorkspace(w)
    if (t.kind.type === 'editor')
      return protectEditors([t], () => send({ op: 'close', id: t.id }))()
    setPopup({
      kind: 'alert',
      title: chat ? 'Close chat tab?' : 'Close tab?',
      keep: canKeep ? () => send({ op: 'background', id: t.id }) : null,
      body:
        'This will close “' +
        t.title +
        '”' +
        (last
          ? ', stop its running process, and remove this pane.'
          : ' and stop its running process.') +
        warning(t) +
        (canKeep ? ' Choose Keep running to reopen it from Agents.' : ''),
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
    if (thread(t.id)?.sessionId) copy(thread(t.id).sessionId)
    else if (agent?.sessionId) copy(agent.sessionId)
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
      [
        'Fork session',
        signals[t.id]?.forkable
          ? () =>
              send({
                op: 'forkTerminal',
                id: t.id,
                pane: pane.id,
                session: signals[t.id].sessionId,
              })
          : null,
        'separator',
      ],
      [
        'View session flow',
        () => setPanels((old) => (old.includes('Session Flow') ? old : [...old, 'Session Flow'])),
      ],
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
    const copyUrl = () => {
      const url = browserUrl(t)
      if (!url) return setToast('Nothing to copy')
      copy(url)
      setToast('Copied URL: ' + url)
    }
    menu(e, [
      ...(t.kind.type === 'browser'
        ? [['Copy URL', copyUrl]]
        : [...fileItems(t), ['Copy session ID', () => copySession(t)]]),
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
    [
      'Add chat',
      'chat',
      () =>
        setPopup({
          kind: 'agent',
          title: 'Add Chat',
          mode: 'chat',
          open: (value) => send({ op: 'surface', pane: node.id, kind: 'chat', value }),
        }),
    ],
    [
      'Add browser tab',
      'web',
      () => send({ op: 'surface', pane: node.id, kind: 'browser', value: 'about:blank' }),
    ],
  ]
  const jump = (id) => {
    setZoom(null)
    setReview(null)
    const dest = views.find((view) =>
      view.spaces.some((w) =>
        leaves(w.root).some((p) => p.content.surfaces.some((t) => t.id === id)),
      ),
    )
    const parked = layout.background.find((space) =>
      leaves(space.root).some((p) => p.content.active === id),
    )
    const owner =
      parked &&
      views.find((v) =>
        v.spaces.some((space) => leaves(space.root).some((p) => p.id === parked.background)),
      )
    activate(id)
    if (owner?.target.key) send({ op: 'showWindow', workspace: owner.target.key })
    if (dest && dest.target.key !== key) send({ op: 'showWindow', workspace: dest.target.key })
  }
  const unread = notices.filter((n) => !n.read)
  const openNotice = (n) => {
    setNotices((old) => old.map((x) => (x.uid === n.uid ? { ...x, read: true } : x)))
    setPopup(null)
    if (
      views.some((v) =>
        v.spaces.some((w) =>
          leaves(w.root).some((p) => p.content.surfaces.some((t) => t.id === n.id)),
        ),
      )
    )
      jump(n.id)
  }
  const notifications = (e) => menu(e, null, 'notifications')
  const search = () => setPopup({ kind: 'output', title: 'Search all terminals', sources: all })
  const findHere = () => {
    if (review === tab.id || !layout.pids[tab.id]) return
    setFind(tab.id)
    requestAnimationFrame(() => document.querySelector('.focused .find-bar input')?.select())
  }
  const palette = () =>
    setPopup({
      kind: 'palette',
      title: 'Command Palette',
      items: [
        ['New Team Workspace', newTeam],
        ['New SSH Workspace', ssh],
        ['Open browser', tools(p)[5][2], labels['new-browser-surface']],
        ['Add Chat', tools(p)[4][2], labels['new-chat-surface']],
        ['New Agent…', newAgent],
        ['Options', () => show('Options')],
        ['File browser', () => toggle('File browser'), labels['toggle-file-browser']],
        ['Worktrees', () => toggle('Worktrees'), labels['toggle-worktree-panel']],
        ['Agent sessions', () => toggle('Agent sessions'), labels['toggle-session-panel']],
        ['Rename tab', () => renameWorkspace(w)],
        ['Reload config', () => window.flowmux.service({ op: 'options' })],
        ['Open unread notification', unread.length ? () => openNotice(unread[0]) : null],
        [
          'Workspace template: Agent + tests + browser',
          () =>
            setPopup({
              kind: 'alert',
              title: 'Create workspace from template?',
              body: '• agent: terminal\n• browser: browser — about:blank\n• tests: terminal',
              action: 'Create',
              primary: true,
              accept: () => launch({ template: true, cwd: tab?.kind.cwd }),
            }),
        ],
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
        ['New workspace', newWorkspace, labels['new-workspace']],
        ['New window', () => openWindow(), labels['new-window']],
        ['New terminal tab', tools(p)[3][2], labels['new-surface']],
        ['Close tab', () => closeTab(p, tab), labels['close-surface']],
        ['Split pane right', tools(p)[1][2], labels['split-right']],
        ['Split pane down', tools(p)[2][2], labels['split-down']],
        ['Toggle pane zoom', tools(p)[0][2], labels['toggle-pane-zoom']],
        ['Copy pane path', () => copy(tab.kind.cwd), labels['copy-pane-path']],
        ['Find in terminal', findHere, labels['terminal-search']],
        ['Search all terminals', search, labels['search-all-terminals']],
        ['Toggle workspace overview', () => setOverview(true), labels['toggle-workspace-overview']],
        ['Open diff review', () => toggleReview(p), labels['open-diff-review']],
      ],
    })
  const ui = {
    document,
    windowKey: key,
    offlineSsh: (id) => !layout.pids[id] && layout.ssh?.[id],
    addSnippet(id, text) {
      const source = all.find((x) => x.t.id === id)
      if (!source || source.w !== w) return
      const rank = (x) => {
        const index = recentPanes.current.indexOf(x.p.id)
        return (x.p.content.active === x.t.id ? 0 : 1000) + (index < 0 ? 999 : index)
      }
      const target = all
        .filter((x) => x.w === w && x.t.kind.type === 'chat')
        .sort((a, b) => rank(a) - rank(b))[0]
      if (!target) return setToast('Open a chat in this workspace to add text to it.')
      jump(target.t.id)
      insertSnippet(target.t.id, text)
    },
    closeEditor(id) {
      const x = all.find((x) => x.t.id === id && x.w === w)
      if (x) closeTab(x.p, x.t)
    },
    focusDirection(direction, id) {
      const source = panes.find((x) => x.content.active === id)
      if (source && !zoom) focusDirection(document, w, source, direction)
    },
    terminals: all
      .filter((x) => x.t.kind.type === 'terminal' && signals[x.t.id]?.sessionId && x.w === w)
      .map(({ t }) => ({
        terminalSurface: t.id,
        sessionId: signals[t.id].sessionId,
        parentId: signals[t.id].parentId,
        provider: signals[t.id].name,
      })),
    resume: (s) => {
      if (s.terminalSurface) {
        const live = ui.terminals.find((t) => t.terminalSurface === s.terminalSurface)
        if (live?.provider === s.provider && live.sessionId === s.sessionId) jump(s.terminalSurface)
        return
      }
      const existing =
        s.sessionId &&
        workspaceTabs(views.flatMap((v) => [...v.spaces, ...v.background])).find(
          (t) => t.kind.agent === s.provider && thread(t.id)?.sessionId === s.sessionId,
        )
      if (existing) return jump(existing.id)
      pendingChat.current = { ...s, known: new Set(all.map((x) => x.t.id)) }
      send({ op: 'surface', kind: 'chat', pane: p.id, value: s.provider })
    },
    freshChat: (id) => setSignals((old) => presence(old, { presence: id })),
    panels,
    toggle,
    show,
    ask,
    confirm,
    options,
    launch,
    newAgent,
    suspended,
    covered: suspended || !!popup || overview,
    dialogOpen: !!popup && !suspended && !overview,
    focusAgent: (id) => {
      setPopup(null)
      jump(id)
    },
    positions: layout.positions,
    newWindow: () => openWindow(),
    toast: setToast,
    teamTasks,
    recipients: all.filter(
      (x) => x.t.kind.type === 'chat' || (w?.team && x.w === w && teamTasks.agents[x.t.id]),
    ),
    chats: all.filter((x) => x.t.kind.type === 'chat'),
    agents: all
      .filter(
        ({ t, w, p }) =>
          signals[t.id] ||
          (w.background &&
            (['terminal', 'chat'].includes(t.kind.type) ||
              (w.focus === p.id && p.content.active === t.id))),
      )
      .map((x) => ({
        ...x,
        agent: signals[x.t.id] || {
          name: x.t.kind.agent || x.t.title,
          status: 'idle',
          since: Date.now(),
        },
      })),
    bar,
    toggleBar: () => {
      localStorage.setItem('agentBar', String(!bar))
      setBar(!bar)
      window.flowmux.service({ op: 'options', options: { agent_bar_mode: !bar } })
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
        <header>{windowTitle}</header>
        {panels.includes('Session Flow') && <SessionFlow key={w?.id} ui={ui} tab={tab} />}
        <div className="work-area">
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
          {tab &&
            ['Worktrees', 'Agent sessions', 'File browser'].map(
              (name) => panels.includes(name) && <Panel key={name} name={name} tab={tab} ui={ui} />,
            )}
        </div>
        {bar && ui.agents.length > 0 && <Agents ui={ui} bar />}
        {options.usage_bar_enabled !== false && ui.agents.some((x) => thread(x.t.id)?.tokens) && (
          <div className="usage-strip">
            <People ui={ui} usage />
          </div>
        )}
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
        <Popup
          key={page?.id ?? popup.kind}
          model={popup}
          close={() => setPopup(null)}
          onCancel={() => {
            if (pagePopup) return pagePopup.cancel()
            menuFocus.current = popup.previousFocus
            setPopup(null)
          }}
        >
          {popup.kind === 'office' ? (
            <Office ui={ui} close={() => setPopup(null)} />
          ) : popup.kind === 'agent' ? (
            <AgentPicker mode={popup.mode} open={popup.open} close={() => setPopup(null)} />
          ) : popup.kind === 'feature' ? (
            popup.title === 'Options' ? (
              <Options options={options} close={() => setPopup(null)} />
            ) : (
              <People
                ui={ui}
                usage={popup.title === 'AI usage'}
                accounts={popup.title === 'AI usage'}
              />
            )
          ) : popup.kind === 'output' ? (
            <OutputSearch sources={popup.sources} jump={jump} close={() => setPopup(null)} />
          ) : popup.kind === 'downloads' ? (
            <Downloads {...popup.browser} />
          ) : popup.kind === 'bookmarks' ? (
            <Bookmarks {...popup.browser} close={() => setPopup(null)} />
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
      const id = shortcut(e, ui.options)
      if (overview) {
        if (e.key === 'Escape') {
          e.preventDefault()
          reset()
        }
        return
      }
      if (!id) return
      if (!p) {
        if (id === 'new-workspace' || id === 'new-window') {
          e.preventDefault()
          ;(id === 'new-window' ? ui.newWindow : ui.newWorkspace)()
        }
        return
      }
      const tabs = p.content.surfaces
      const tools = ui.tools(p)
      const actions = {
        'new-window': ui.newWindow,
        'new-workspace': ui.newWorkspace,
        'new-surface': tools[3][2],
        'new-browser-surface': tools[5][2],
        'new-chat-surface': tools[4][2],
        'split-right': tools[1][2],
        'split-down': tools[2][2],
        'toggle-pane-zoom': tools[0][2],
        'toggle-workspace-overview': ui.overview,
        'command-palette': palette,
        'terminal-search': ui.findHere,
        'open-diff-review': () => ui.toggleReview(p),
        'open-tig': () => send({ op: 'launch', pane: p.id, cwd: tab.kind.cwd, program: 'tig' }),
        'rename-active-workspace': rename,
        'search-all-terminals': ui.search,
        'copy-pane-path': () => copy(tab.kind.cwd),
        'quit-app': ui.quit,
        'close-surface': () => ui.closeTab(p, tab),
        'toggle-worktree-panel': () => ui.toggle('Worktrees'),
        'toggle-file-browser': () => ui.toggle('File browser'),
        'toggle-session-panel': () => ui.toggle('Agent sessions'),
        'toggle-session-flow': () => ui.toggle('Session Flow'),
        'toggle-agent-office': () => ui.show('AgentOffice'),
        'toggle-usage-popover': () => ui.show('AI usage'),
      }
      let run = actions[id]
      if (id === 'next-workspace' || id === 'prev-workspace')
        run = () =>
          ui.select(
            spaces[
              (spaces.indexOf(w) + (id === 'prev-workspace' ? -1 : 1) + spaces.length) %
                spaces.length
            ],
          )
      if (id === 'next-surface' || id === 'prev-surface')
        run = () =>
          activate(
            tabs[(tabs.indexOf(tab) + (id === 'prev-surface' ? -1 : 1) + tabs.length) % tabs.length]
              .id,
          )
      if (id.startsWith('workspace-')) {
        const target = spaces[Number(id.slice(10)) - 1]
        if (target) run = () => ui.select(target)
      }
      if (id.startsWith('focus-') && !ui.zoom)
        run = () => focusDirection(document, w, p, id.slice(6))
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
