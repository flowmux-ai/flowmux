// SPDX-License-Identifier: GPL-3.0-or-later
import { composing } from '../accelerators.cjs'
import React, { useState, useCallback, useEffect, useLayoutEffect, useReducer, useRef } from 'react'
import { createPortal } from 'react-dom'
import {
  acceptDrop,
  openWindow,
  reserveWorkspace,
  project,
  commitWindows,
  moveToWindow,
  windowLost,
  failedWindowRequest,
} from './windows'
import { createRoot } from 'react-dom/client'
import { Tree, leaves, activeTab, activate } from './panes'
import { fileClipboard, rootPaste } from './files'
import { hostLayout, switchTo } from './switching'
import {
  syncSessions,
  observeAgent,
  terminalRequest,
  visibleCodexSession,
  receive,
  focusTerminal,
  getSession,
  onNotice,
} from './terminal'
import { installTooltips } from './tooltip'
import { OutputSearch } from './search'
import { Inbox } from './notifications'
import {
  kinds as notificationKinds,
  level as notificationLevel,
  suppressed,
  chatTask,
  terminalTransition,
  repeats,
  remember,
} from '../notifications.cjs'
import { SessionFlow } from './flow'
import { Office } from './office'
import { Agents, agentSummary, presence } from './agents'
import { chatDetail } from '../transcript-work.cjs'
import { Destination, destinations } from './handoff'
import Sidebar from './sidebar'
import { Bookmarks, Downloads, browserUrl, chatLabels, controlChat, openChat, readerFiles } from './surfaces'
import { Popup } from './popups'
import { SignIn } from './browser-tools'
import { SshBar, SshPorts } from './ssh'
import { Tool, Icon, KeyHints } from './icons'
import '@fontsource-variable/inter'
import '@fontsource-variable/jetbrains-mono'
import '@fontsource-variable/noto-sans-kr'
import { focusColor, focusOpacity, lightTheme, palette as terminalPalette } from './themes'
import { Options, shortcut, shortcuts, hints, appKeys } from './options'
import { AgentPicker, Panel, PinnedLimits, UsagePopover, chatProviders } from './panels'
import { Welcome } from './welcome'
import { TerminalPreview } from './terminal-preview'
import {
  viewEvent,
  onChatStatus,
  thread,
  editorPreview,
  editorMounted,
  pruneViews,
  reviewDrafts,
  finishEditors,
  dirty,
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

const unsentChat = (t) => {
  if (t.kind.type !== 'chat') return false
  const c = thread(t.id)
  return c?.draft || c?.queue.length || c?.recovered?.length || c?.files.length
}
const statusHint = 'Run /status in this Codex tab, open Session, then copy the session ID again.'
function focusDirection(document, w, p, direction) {
  const element = (id) => document.querySelector('[data-pane="' + id + '"]')
  const rect = (id) => element(id)?.getBoundingClientRect()
  const here = rect(p.id)
  if (!here) return
  // Files and Worktrees follow the panes on the right, as in GTK.
  const tools = [...document.querySelectorAll('.work-area > .project-panel:not(.session-panel)')]
  const enter = (tool) => tool.querySelector('.file-row, .panel-scroll button, button')?.focus()
  const inside = tools.findIndex((tool) => tool.contains(document.activeElement))
  if (inside >= 0 && ['left', 'right'].includes(direction)) {
    const next = tools[inside + (direction === 'left' ? -1 : 1)]
    if (next) enter(next)
    else if (direction === 'left')
      element(p.id).querySelector('.xterm-helper-textarea, textarea, iframe:not([hidden]), input:not(.file-path)')?.focus()
    return
  }
  const target = leaves(w.root)
    .filter((x) => x !== p && rect(x.id))
    .map((x) => {
      const r = rect(x.id)
      const dx = r.x + r.width / 2 - here.x - here.width / 2,
        dy = r.y + r.height / 2 - here.y - here.height / 2
      const dist = { left: -dx, right: dx, up: -dy, down: dy }[direction]
      // A pane diagonally across is not in that direction.
      const beside = ['left', 'right'].includes(direction)
        ? Math.abs(dy) < Math.max(r.height, here.height)
        : Math.abs(dx) < Math.max(r.width, here.width)
      return { x, dist: beside ? dist : 0, score: Math.hypot(dx, dy) }
    })
    .filter((y) => y.dist > 1)
    .sort((a, b) => a.score - b.score)[0]
  if (target) activate(target.x.content.active)
  else if (direction === 'right' && tools[0]) enter(tools[0])
}
// Resolve ownership at click time. A notification can outlive a tab move.
// A parked tab belongs to the window containing its original pane.
function surfaceWindow(views, id) {
  const hasTab = (pane) => pane.content.surfaces.some((t) => t.id === id)
  const parked = views[0]?.background.find((w) => leaves(w.root).some(hasTab))
  return views.find((view) =>
    view.spaces.some((w) =>
      leaves(w.root).some((p) => (parked ? p.id === parked.background : hasTab(p))),
    ),
  )?.target
}

// Files to open in the focused pane of the main window once a layout exists.
const readerQueue = []
function openReader(views) {
  const v = views.find((x) => !x.target.key)
  const w = v?.spaces.find((x) => x.id === v.current)
  if (!w) return
  for (const file of readerQueue.splice(0)) {
    readerFiles.set(file, '')
    send({ op: 'surface', kind: 'editor', pane: w.focus, value: file })
  }
}
function Desktop() {
  const [options, setOptions] = useState({})
  const [release, setRelease] = useState({})
  const [layout, setLayout] = useState(null)
  const [pageDialogs, setPageDialogs] = useState({})
  const [loadErrors, setLoadErrors] = useState({})
  const [suspended, suspend] = useState(false)
  const [request, setRequest] = useState(null)
  const [signals, setSignals] = useState({})
  const [liveAgents, setLiveAgents] = useState(() => new Set())
  const [teamTasks, setTeamTasks] = useState({ agents: {}, jobs: [] })
  const [hosted, setHosted] = useState([])
  const [bar, setBar] = useState(() => localStorage.getItem('agentBar') === 'true')
  const [welcome, setWelcome] = useState(false)
  const [notices, renderNotices] = useState([])
  // The CLI can read the inbox before the next render.
  const noticesRef = useRef(notices)
  const setNotices = useCallback((next) => {
    noticesRef.current = typeof next === 'function' ? next(noticesRef.current) : next
    renderNotices(noticesRef.current)
  }, [])
  const layoutRef = useRef(layout)
  const viewsRef = useRef([])
  // Like the GTK app, showing a tab acknowledges the notifications it raised.
  const focused = layout?.spaces.find((w) => w.id === layout.current)
  const shown = focused && leaves(focused.root).find((p) => p.id === focused.focus)?.content.active
  useEffect(() => {
    if (!shown) return
    const acknowledge = () =>
      setNotices((old) =>
        old.some((n) => !n.read && n.id === shown)
          ? old.map((n) => (n.id === shown ? { ...n, read: true } : n))
          : old,
      )
    acknowledge()
    // A turn can finish in the shown tab while another application has focus.
    const win = surfaceWindow(viewsRef.current, shown)?.doc.defaultView
    win?.addEventListener('focus', acknowledge)
    return () => win?.removeEventListener('focus', acknowledge)
  }, [shown])
  useEffect(() => send({ op: 'shortcuts', keys: appKeys(options) }), [options])
  const unread = notices.filter((n) => !n.read).length
  useEffect(() => send({ op: 'badge', count: unread }), [unread])
  // A notification read or deleted here also leaves the OS notification center.
  const pending = useRef(new Set())
  const hostedNotices = useRef(new Map())
  useEffect(() => {
    const current = new Set(notices.filter((n) => !n.read).map((n) => n.nid))
    const ids = [...pending.current].filter((nid) => !current.has(nid))
    pending.current = current
    if (!ids.length) return
    send({ op: 'noticesRead', ids })
    // The Agent Host keeps its own list for other windows and the next start.
    const read = new Set(notices.map((n) => n.nid))
    for (const nid of ids) {
      const epoch = hostedNotices.current.get(nid)
      if (epoch)
        window.flowmux
          .service({ op: 'hostedNotices', epoch, ids: [nid], action: read.has(nid) ? 'read' : 'dismiss' })
          .catch((e) => console.warn(e.message))
    }
  }, [notices])
  const [error, setError] = useState('')
  // Session Flow lists the conversations of open chats, which live outside React state.
  const [, sessionChanged] = useReducer((n) => n + 1, 0)
  useEffect(() => {
    let history
    let sequence = 0
    const sources = new Map()
    const turns = new Map()
    const recent = new Map()
    // Like GTK's is_source_focused: the tab is active in the focused pane of a
    // focused window.
    const sourceFocused = (id) =>
      viewsRef.current.some((v) => {
        const w = v.spaces.find((x) => x.id === v.current)
        const pane = w && leaves(w.root).find((p) => p.id === w.focus)
        return pane?.content.active === id && v.target.doc.hasFocus()
      })
    onNotice((id, message, detail, given) => {
      const origin = sources.get(id)
      if (!origin) return
      const level = notificationKinds[detail?.level ?? given]
        ? (detail?.level ?? given)
        : notificationLevel(message)
      // Snapshot the provider before the terminal exits or starts another agent.
      const provider = turns.get(id)?.name || origin.agent
      const hint = provider || detail?.title || (!given && message) || ''
      const key = hint.trim().split(/\s+/, 1)[0].toLowerCase()
      const agent = Object.hasOwn(chatLabels, key)
        ? chatLabels[key]
        : key === 'antigravity' ? 'Antigravity' : provider
      let title = detail?.title ?? message
      let body = detail?.body ?? ''
      if (given === 'bell') {
        // BEL has no text or outcome. Identify the source without copying terminal output.
        title = (agent || 'Terminal') + ' notification'
        body = origin.source
      } else if (given === 'turn_completed' || given === 'needs_input') {
        title = (agent || 'Agent') + (given === 'turn_completed' ? ' ready' : ' needs your input')
        body = message || origin.source
      }
      const time = Date.now()
      // Only text without a known cause can repeat. Each request or turn is its own.
      if (given && given !== 'bell') recent.delete(id)
      else if (repeats(recent, { id, title, body, level, time })) return
      // GTK marks a suppressed notification read at once.
      const quiet = suppressed(level, sourceFocused(id))
      const nid = crypto.randomUUID()
      if (!quiet) send({ op: 'notify', id, nid, title: body ? title : 'Flowmux', message: body || title, level })
      const notice = {
        ...origin,
        id,
        agent,
        title,
        body,
        level,
        kind: notificationKinds[level],
        time,
        uid: ++sequence,
        nid,
        read: quiet,
        detail,
      }
      setNotices((old) => remember(old, notice))
    })
    onChatStatus((id, name, status, error) => {
      const chat = thread(id)
      const detail = chatDetail(chat)
      setSignals((old) => presence(old, { presence: id, name, status, detail }))
      if (error) notice(id, error, undefined, 'error')
      else if (status === 'done')
        notice(id, chatTask(chat, detail), undefined, 'turn_completed')
    }, (id) => setSignals((old) => presence(old, { presence: id })), sessionChanged)
    function revealNotification(id) {
      if (!sources.has(id)) return
      activate(id)
      const target = surfaceWindow(viewsRef.current, id)
      send({ op: 'showWindow', workspace: target?.key })
    }
    // Agent Host sessions report on their own, with or without a tab here.
    let started = false
    function showHosted(rows) {
      for (const row of rows)
        for (const { id: nid, title, body, level, time } of row.notices) {
          if (hostedNotices.current.has(nid)) continue
          hostedNotices.current.set(nid, row.epoch)
          const id = row.local || row.instance
          const quiet = suppressed(level, sourceFocused(id))
          // Entries from before this start are listed without interrupting.
          if (started && !quiet) send({ op: 'notify', id, nid, title, message: body || title, level })
          const notice = { ...sources.get(id), id, instance: row.instance, agent: row.provider,
            source: row.label, title, body, level, kind: notificationKinds[level], time,
            uid: ++sequence, nid, read: quiet, detail: { surface: row.local || null } }
          setNotices((old) => remember(old, notice))
        }
      started = true
    }
    // CLI notification requests use the GTK reply shapes.
    function inbox({ request, verb, unread_only, notification_id }) {
      const list = noticesRef.current
      const reply = (value) => send({ op: 'noticesResult', request, value })
      const state = (changed) => reply({ notification_state: { changed } })
      const unread = list.filter((n) => !n.read)
      if (verb === 'notifications_list')
        return reply({
          notifications: {
            // The inbox keeps the newest first. The CLI lists the oldest first.
            entries: (unread_only ? unread : list)
              .slice()
              .reverse()
              .map((n) => ({
                id: n.nid,
                title: n.title,
                body: n.body,
                level: n.detail?.level ?? n.level,
                created_at: new Date(n.time).toISOString(),
                read: n.read,
                pane: n.detail?.pane ?? null,
                surface: n.detail ? n.detail.surface : n.id,
                workspace: n.workspace ?? null,
              })),
            unread_count: unread.length,
          },
        })
      if (verb === 'notifications_clear') {
        setNotices([])
        return state(list.length > 0)
      }
      const target =
        verb === 'notification_jump_to_unread'
          ? unread.at(-1)
          : list.find((n) => n.nid === notification_id)
      if (!target)
        return verb === 'notification_jump_to_unread'
          ? state(false)
          : reply({ error: { code: 'not_found', message: 'No such notification' } })
      // A closed source tab cannot be shown, so its notification stays unread.
      if (verb !== 'notification_mark_read' && !sources.has(target.id)) return state(false)
      const read = (x) =>
        verb === 'notification_mark_read' ? x.nid === target.nid : x.id === target.id
      setNotices((old) => old.map((x) => (read(x) ? { ...x, read: true } : x)))
      if (verb !== 'notification_mark_read') revealNotification(target.id)
      // Opening reports whether its tab could be shown, read or not.
      state(verb === 'notification_open' || !target.read)
    }
    window.flowmux.start((event) => {
      if (typeof event.suspended === 'boolean') {
        suspend(event.suspended)
        return
      }
      if (event.history) {
        history = event.history
        for (const s of event.sessions || [])
          if (s.surface)
            viewEvent({ chat: s.surface, sessionId: s.sessionId, preferences: s.settings })
        return
      }
      if (event.release) {
        setRelease(event.release)
        return
      }
      if (event.welcome) return setWelcome(true)
      if (event.openFiles) {
        readerQueue.push(...event.openFiles)
        return openReader(viewsRef.current)
      }
      if (event.settings) {
        setOptions(event.settings)
        configure(event.settings)
        if (typeof event.settings.agent_bar_mode === 'boolean')
          setBar(event.settings.agent_bar_mode)
        return
      }
      if (event.sshPortsChanged) {
        window.dispatchEvent(
          new CustomEvent('ssh-ports-changed', { detail: event.sshPortsChanged }),
        )
        return
      }
      if (event.folderChanged)
        return window.dispatchEvent(
          new CustomEvent('folder-changed', { detail: event.folderChanged }),
        )
      if (event.hosted) {
        showHosted(event.hosted)
        return setHosted(event.hosted)
      }
      if (event.teamTasks) return setTeamTasks(event.teamTasks)
      if (event.notificationClick) {
        const id = event.notificationClick
        // A background session has no tab to show. Its row is in Agents.
        if (!sources.has(id)) return send({ op: 'showWindow' })
        setNotices((old) => old.map((n) => (n.id === id ? { ...n, read: true } : n)))
        return revealNotification(id)
      }
      if (event.focusSurface) {
        activate(event.focusSurface)
        return
      }
      if (event.notice) return notice(event.notice, event.message, event.detail)
      if (event.browser && event.pageDialog !== undefined) {
        setPageDialogs((old) => {
          const next = { ...old }
          if (event.pageDialog) next[event.browser] = event.pageDialog
          else delete next[event.browser]
          return next
        })
        return
      }
      if (event.browser && event.loadError !== undefined)
        return setLoadErrors((old) => ({ ...old, [event.browser]: event.loadError }))
      if (event.shortcutKey) {
        // Replay a key the browser page took as the window shortcut it is.
        const doc =
          viewsRef.current
            .map((v) => v.target.doc)
            .find((d) => d.querySelector(`[data-surface="${event.browser}"]`)) || document
        doc.dispatchEvent(
          new KeyboardEvent('keydown', { ...event.shortcutKey, bubbles: true, cancelable: true }),
        )
        return
      }
      if (event.chat || event.browser) {
        viewEvent(event)
        if (event.chat && (event.retry !== undefined || event.work || event.activity)) {
          const chat = thread(event.chat)
          const detail = chatDetail(chat)
          const retry = chat.retry
          setSignals((old) => {
            const agent = old[event.chat]
            if (agent?.status !== 'working' || (agent.detail === detail && agent.retry === retry))
              return old
            return { ...old, [event.chat]: { ...agent, retry, detail } }
          })
        }
        if (event.approval !== undefined) {
          const detail = chatDetail(thread(event.chat))
          setSignals((old) =>
            presence(old, {
              presence: event.chat,
              name: event.name,
              status: event.approval ? 'blocked' : 'working',
              detail,
            }),
          )
          if (event.approval) notice(event.chat, event.approval.title, undefined, 'needs_input')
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
      if (event.notices) return inbox(event.notices)
      if (event.chatControl) {
        const { id, request } = event.chatControl
        return controlChat(request, () => layoutRef.current).then(
          (value) => send({ op: 'chatResult', request: id, value }),
          (e) => send({ op: 'chatResult', request: id, failure: e.message }),
        )
      }
      if (event.bytes || event.written) return receive(event)
      // Titles and restored conversation IDs can outlive the agent process.
      if (event.chatConnection || (event.presence && event.process)) {
        const id = event.chatConnection || event.presence
        const live = event.chatConnection ? event.connected : !!event.name
        setLiveAgents((old) => {
          if (old.has(id) === live) return old
          const next = new Set(old)
          if (live) next.add(id)
          else next.delete(id)
          return next
        })
        if (event.chatConnection) return
      }
      if (event.presence) {
        if (event.process) {
          observeAgent(event)
          const level = terminalTransition(turns, event)
          const id = event.presence
          const hook = event.notification
          // The hook's own notification says more than the transition it caused.
          if (hook) notice(id, hook.title, { ...hook, surface: id }, 'hook')
          else if (level === 'error') {
            const title = (chatLabels[event.name] || event.name) + ' stopped'
            notice(id, title, { title, body: event.detail || '', level, surface: id }, level)
          }
          else if (level) {
            const prompt = level === 'needs_input' ? event.progress : undefined
            notice(id, event.detail || prompt || turns.get(id).task, undefined, level)
          }
        }
        return setSignals((old) => presence(old, event))
      }
      if (event.error) {
        failedWindowRequest(event.failedWorkspace)
        return setError(event.error)
      }
      if (event.closeWindow) {
        const view = viewsRef.current.find((v) => v.target.key === event.closeWindow)
        if (view && !view.spaces.length) {
          view.target.keepEmpty = false
          return setLayout((old) => ({ ...old }))
        }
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
          for (const t of pane.content.surfaces) {
            const source = w.name === t.title ? w.name : w.name + ' / ' + t.title
            sources.set(t.id, { workspace: w.id, source, agent: t.kind.agent })
          }
      const ids = new Set(sources.keys())
      for (const id of turns.keys()) if (!event.pids[id]) turns.delete(id)
      pruneViews(ids)
      setLiveAgents((old) => {
        const keep = (id) => ids.has(id) && !event.exited?.[id]
        return [...old].every(keep) ? old : new Set([...old].filter(keep))
      })
      setPageDialogs((old) =>
        Object.keys(old).some((id) => !ids.has(id))
          ? Object.fromEntries(Object.entries(old).filter(([id]) => ids.has(id)))
          : old,
      )
      setLoadErrors((old) =>
        Object.keys(old).some((id) => !ids.has(id))
          ? Object.fromEntries(Object.entries(old).filter(([id]) => ids.has(id)))
          : old,
      )
      setSignals((old) =>
        Object.keys(old).some((id) => !ids.has(id))
          ? Object.fromEntries(Object.entries(old).filter(([id]) => ids.has(id)))
          : old,
      )
      syncSessions(event.pids, history, event.exited, event.ssh)
      if (history) {
        history = undefined
        send({ op: 'historyApplied' })
      }
      layoutRef.current = event
      hostLayout(event, setLayout)
    })
  }, [])
  useEffect(() => {
    if (!error || !layout) return
    const timeout = setTimeout(() => setError(''), 4500)
    return () => clearTimeout(timeout)
  }, [error, Boolean(layout)])
  const views = React.useMemo(() => (layout ? project(layout) : []), [layout])
  viewsRef.current = views
  useEffect(() => openReader(views), [views])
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
          release={release}
          layout={view}
          pageDialogs={pageDialogs}
          loadErrors={loadErrors}
          suspended={suspended}
          views={views}
          liveAgents={liveAgents}
          signals={signals}
          setSignals={setSignals}
          hosted={hosted}
          teamTasks={teamTasks}
          bar={bar}
          setBar={setBar}
          notices={notices}
          setNotices={setNotices}
          error={error}
          request={request}
          welcome={!key && welcome}
          endWelcome={() => setWelcome(false)}
        />
      </KeyHints.Provider>
    )
    return key ? createPortal(app, root, key) : <React.Fragment key="main">{app}</React.Fragment>
  })
}
function App({
  pageDialogs,
  loadErrors,
  release,
  options,
  layout,
  views,
  suspended,
  liveAgents,
  signals,
  setSignals,
  hosted,
  teamTasks,
  bar,
  setBar,
  notices,
  setNotices,
  error,
  request,
  welcome,
  endWelcome,
}) {
  const labels = React.useContext(KeyHints)
  const { key, doc: document } = layout.target
  useEffect(() => installTooltips(document), [document])
  const newWorkspace = () => send({ op: 'workspace', workspace: reserveWorkspace(key), source: tab?.id })
  const launch = (params) => send({ op: 'launch', workspace: reserveWorkspace(key), ...params })
  const [panels, setPanels] = useState([])
  const flow = React.useRef(null)
  const toggle = (name) =>
    name === 'Session Flow'
      ? flow.current?.toggle()
      : setPanels((old) => (old.includes(name) ? old.filter((x) => x !== name) : [...old, name]))
  const ask = (title, value, accept) => setPopup({ kind: 'edit', title, value, accept })
  const confirm = (title, body, accept, action = 'Remove', alternative) =>
    setPopup({ kind: 'alert', title, body, accept, action, alternative, destructive: true })
  const show = (name) => {
    const kind = name === 'AI usage' ? 'usage' : name === 'AgentOffice' ? 'office' : 'feature'
    setPopup((old) => (kind !== 'feature' && old?.kind === kind ? null : { kind, title: name }))
  }
  // GTK's Add Chat starts in the pane's folder, or the workspace's for a browser tab.
  const chatFolder = (node, workspace) => {
    const t = node && activeTab(node)
    return t?.kind.fileBrowserRoot || (t?.kind.type !== 'browser' && t?.kind.cwd) || workspace?.cwd || ''
  }
  const startChat = async ({ provider, cwd, preferences, sessionId, draft }, destination) => {
    try {
      const chat = await openChat({ agent: provider, cwd, ...destination })
      viewEvent({ chat, sessionId, draft, preferences })
    } catch (e) {
      if (destination.workspace) failedWindowRequest(destination.workspace)
      setToast(e.message)
    }
  }
  const chatIn = (pane) => (provider, cwd, preferences) =>
    startChat({ provider, cwd, preferences }, { pane })
  const addChat = (node, workspace, extra = {}) =>
    setPopup((old) =>
      old?.kind === 'agent'
        ? old
        : {
            kind: 'agent',
            title: 'Add Chat',
            mode: 'chat',
            cwd: chatFolder(node, workspace),
            open: chatIn(node.id),
            ...extra,
          },
    )
  // From a workspace creation menu, Chat opens a workspace with only the chat
  // (GTK's New Chat); from Agents it joins the focused local pane.
  const newAgent = (creation) =>
    setPopup({
      kind: 'agent',
      title: 'New Agent',
      mode: 'ask',
      open: (params, separate) => separate || !p || w?.ssh
        ? launch(params)
        : send({ op: 'launch', pane: p.id, ...params }),
      ...(creation === true
        ? {
            workspace: true,
            chatTitle: 'New Chat',
            cwd: (w?.ssh ? '' : chatFolder(p, w)) || '~',
            openChat: (provider, cwd, preferences) =>
              startChat({ provider, cwd, preferences }, { workspace: reserveWorkspace(key) }),
          }
        : p && !w?.ssh
          ? { cwd: chatFolder(p, w), openChat: chatIn(p.id) }
          : {}),
    })
  const ssh = () => setPopup({ kind: 'ssh', title: 'New SSH Workspace', accept: launch })
  const newTeam = () => launch({ team: true, cwd: tab?.kind.cwd })
  const creationItems = [
    ['New Agent…', () => newAgent(true)],
    ['New workspace', newWorkspace],
    ['New SSH Workspace', ssh],
    ['New Team Workspace', newTeam],
  ]
  useLayoutEffect(() => {
    const root = document.documentElement
    root.classList.toggle('light', lightTheme(options))
    root.style.setProperty('--zoom', (options.zoom_percent || 100) / 100)
    const opacity = focusOpacity(options)
    root.style.setProperty('--pane-focus-full', focusColor(options))
    root.style.setProperty(
      '--pane-focus',
      focusColor(options) +
        Math.round((opacity * 255) / 100)
          .toString(16)
          .padStart(2, '0'),
    )
    const colors = terminalPalette(options)
    root.style.setProperty('--term-bg', colors.background)
    root.style.setProperty('--term-fg', colors.foreground)
    root.style.setProperty(
      '--map-width',
      (options.terminal_minimap_enabled === false ? 0 : (options.terminal_minimap_width ?? 40)) +
        'px',
    )
    root.style.setProperty('--map-alpha', (options.terminal_minimap_opacity ?? 50) / 100)
    root.dataset.minimap = options.terminal_minimap_enabled === false ? 'off' : 'on'
  }, [options, document])
  const [overlay, setPopup] = useState(null)
  const [plans, setPlans] = useState(null)
  useEffect(() => {
    if (!welcome) return
    endWelcome()
    setPopup({ kind: 'welcome', title: 'Welcome to Flowmux' })
  }, [welcome])
  const menuFocus = React.useRef(null)
  const [toast, showToast] = useState(null)
  const setToast = (message) => showToast({ message, duration: 2400 })
  const clipboardToast = (message) =>
    showToast({ message, duration: message === statusHint ? 5000 : 1400, clipboard: true })
  useEffect(() => {
    if (!toast) return
    const timer = setTimeout(() => showToast(null), toast.duration)
    return () => clearTimeout(timer)
  }, [toast])
  const [zoom, setZoom] = useState(null)
  const [find, setFind] = useState(null)
  // The tabs showing Review. Each pane has its own, as in GTK.
  const [reviews, setReviews] = useState(() => new Set())
  const [overview, setOverview] = useState(false)
  const toggleOverview = () => setOverview((o) => !o)
  const { spaces, current } = layout
  const w = spaces.find((x) => x.id === current)
  const panes = w ? leaves(w.root) : [],
    p = panes.find((x) => x.id === w?.focus),
    tab = p && activeTab(p)
  // Keep at most one inactive editor in this window, including when switching
  // directly between two documents. The pane owns and releases the frames.
  const editorId = tab?.kind.type === 'editor' ? tab.id : null
  const [editors, setEditors] = useState({ active: editorId })
  if (editors.active !== editorId) {
    const last = editors.active || editors.previous
    setEditors({ active: editorId, previous: last !== editorId && editorMounted(last) ? last : null })
  }
  useEffect(() => {
    if (!editors.previous) return
    const timer = setTimeout(() => setEditors({ active: editorId }), 60000)
    return () => clearTimeout(timer)
  }, [editors])
  const windowTitle = tab?.title?.trim() ? 'flowmux - ' + tab.title.trim() : 'Flowmux'
  // A hidden tab must never cover another workspace. Keep this dialog
  // queued while another popup, review, or application close sheet is open.
  const dialogTab =
    !overlay &&
    !suspended &&
    !overview &&
    panes.find(
      (n) =>
        (!zoom || n.id === zoom) && !reviews.has(n.content.active) && pageDialogs[n.content.active],
    )?.content.active
  const page = pageDialogs[dialogTab]
  const pagePopup = React.useMemo(() => {
    if (!page) return null
    const respond = (op, text, credentials) =>
      window.flowmux
        .service({
          op: 'browser',
          window: key,
          id: dialogTab,
          action: 'answerDialog',
          answer: { op, id: page.id, text, ...credentials },
        })
        .catch((e) => setToast(e.message))
    return {
      kind: 'page-dialog',
      title: page.heading,
      body: page.message,
      value: page.kind === 'prompt' ? page.default_text : undefined,
      // A site permission offers Deny and Allow, with Deny as the default (GTK).
      primary: page.kind !== 'prompt' && !page.permission,
      alert: page.kind === 'alert',
      ...(page.permission && { action: 'Allow', cancelLabel: 'Deny' }),
      signIn: page.credentials && ((entry) => respond('accept', undefined, entry)),
      accept: (text) => respond('accept', text),
      cancel: () => respond('dismiss'),
    }
  }, [page, dialogTab, key])
  const popup = overlay || pagePopup
  // GTK preloads settings for the first Add Chat. On Windows CLI shims can
  // start large process trees that outlive a terminal-only session.
  const preloaded = React.useRef(false)
  useEffect(() => {
    if (platform === 'win32' || preloaded.current || !layout.spaces.length) return
    preloaded.current = true
    window.flowmux
      .service({ op: 'chatAgents' })
      .then((labels) =>
        window.flowmux.service({
          op: 'warmChatCatalogs',
          cwd: (p && !w?.ssh && chatFolder(p, w)) || '~',
          providers: chatProviders(labels),
        }),
      )
      .catch(() => {})
  }, [layout.spaces.length])
  const recentPanes = React.useRef([])
  useLayoutEffect(() => {
    if (!p) return
    recentPanes.current = [p.id, ...recentPanes.current.filter((id) => id !== p.id)].slice(0, 128)
  }, [p?.id])
  const workspaceTabs = (spaces) =>
    spaces.flatMap((x) => leaves(x.root).flatMap((p) => p.content.surfaces))
  const protectTabs =
    (tabs, close, pending, checked) =>
    async (choice = 'check') => {
      try {
        const unsaved = tabs.find((t) => {
          const draft = reviewDrafts.get(t.id)
          return draft && (draft.saving || draft.text.trim() !== (draft.original || ''))
        })
        if (unsaved) {
          const message = 'Save or cancel your review comment before closing this tab.'
          pending?.finish(message)
          jump(unsaved.id)
          setReviews((old) => new Set(old).add(unsaved.id))
          setToast(message)
          return
        }
        const browsers = tabs.filter((t) => t.kind.type === 'browser')
        const review = async (t, confirmed) => {
          const result = await window.flowmux.service({
            op: 'checkBrowserClose',
            id: t.id,
            confirmed,
          })
          if (result.problem) throw Error(result.problem)
          return result
        }
        const verify = () => Promise.all(browsers.map((t, i) => review(t, checked[i].key)))
        if (browsers.length && !checked) {
          checked = await Promise.all(browsers.map((t) => review(t)))
          if (pending && pending !== externalClose.current) return
          const sites = checked.map((row) => row.site).filter(Boolean)
          if (sites.length) {
            const hosts = [...new Set(sites)]
            return setPopup({
              kind: 'alert',
              title: sites.length === 1 ? 'Leave site?' : 'Leave ' + sites.length + ' tabs?',
              body:
                'Changes you made on ' +
                hosts.slice(0, 8).join(', ') +
                (hosts.length > 8 ? ' and ' + (hosts.length - 8) + ' more sites' : '') +
                ' may not be saved.',
              action: 'Leave',
              destructive: true,
              pending,
              accept: protectTabs(tabs, close, pending, checked),
            })
          }
        }
        if (checked && choice !== 'check') await verify()
        if (pending && pending !== externalClose.current) return
        const files = await finishEditors(tabs, choice)
        if (pending && pending !== externalClose.current) return
        if (!files.length) {
          if (checked) await verify()
          if (!pending || pending === externalClose.current) return close()
          return
        }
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
          accept: () => protectTabs(tabs, close, pending, checked)('save'),
          discard: () => protectTabs(tabs, close, pending, checked)('discard'),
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
      const proceed = () => protectTabs(tabs, () => pending.finish(), pending)()
      const busy = tabs.find(
        (t) => t.kind.type === 'chat' && (thread(t.id)?.status === 'working' || unsentChat(t)),
      )
      if (busy)
        setPopup({
          kind: 'alert',
          pending,
          closeTabs: tabs,
          chatTab: !!e.detail.surface,
          title: e.detail.surface ? 'Close chat tab?' : 'Close pane?',
          body: e.detail.surface
            ? 'This will close “' + busy.title + '”.'
            : 'This will close all tabs in this pane, including “' + busy.title + '”.',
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
  const confirmClose = (tabs, close, model) =>
    setPopup({
      kind: 'alert',
      destructive: true,
      closeTabs: tabs,
      accept: protectTabs(tabs, close),
      ...model,
    })
  const confirmWindow = () => {
    if (key) return closeSpaces(true)
    const tabs = workspaceTabs(views.flatMap((v) => [...v.spaces, ...v.background]))
    const quit = () => {
      const history = snapshot()
      for (const t of tabs) if (liveAgents.has(t.id)) delete history[t.id]
      send({ op: 'quit', history })
    }
    confirmClose(tabs, quit, {
      title: 'Quit Flowmux?',
      body: layout.background.length
        ? 'This will close all windows and end local sessions, including those in Background.'
        : 'This will close all windows and end local sessions.',
      action: 'Quit',
      quitAll: true,
      keep: () => send({ op: 'keepRunning' }),
      keepHint: 'Keep running hides all windows. Reopen Flowmux to return.',
    })
  }
  const closeSpaces = (closingWindow = false) => {
    if (!spaces.length) return
    const workspaces = spaces.map((x) => x.id)
    const close = (background) => {
      if (key && !closingWindow) layout.target.keepEmpty = true
      if (background) workspaces.forEach((workspace) => send({ op: 'backgroundWorkspace', workspace }))
      else send({ op: 'closeWorkspaces', workspaces })
    }
    confirmClose(workspaceTabs(spaces), () => close(false), {
      title: closingWindow ? 'Close window?' : 'Close all workspaces?',
      body:
        spaces.length === 1
          ? 'This will close “' + spaces[0].name + '” and all its tabs.'
          : 'This will close all ' + spaces.length + ' workspaces in this window and their tabs.',
      action: closingWindow ? 'Close window' : 'Close all',
      keep: () => close(true),
    })
  }
  useEffect(() => {
    if (request && (key ? request.closeWindow === key : request.confirmQuit)) confirmWindow()
  }, [request])
  useLayoutEffect(() => {
    document.title = overview ? 'Workspace overview mode' : windowTitle
    for (const id of running) if (!layout.pids[id]) running.delete(id)
    setZoom((old) => (old === p?.id ? old : null))
    setFind((old) => (old === tab?.id ? old : null))
    setReviews((old) => {
      const kept = all.filter((x) => old.has(x.t.id)).map((x) => x.t.id)
      return kept.length === old.size ? old : new Set(kept)
    })
  }, [layout, overview])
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
  useEffect(() => {
    const update = ({ detail }) => {
      if (detail.running) running.add(detail.id)
      else running.delete(detail.id)
    }
    window.addEventListener('shell-state', update)
    return () => window.removeEventListener('shell-state', update)
  }, [])
  // Re-evaluate while the dialog is open. A turn can finish or an agent can exit.
  const closeDialog = (model) => {
    const tabs = model.closeTabs
    const terminal = (t) => t.kind.type === 'terminal' && layout.pids[t.id]
    const agent = tabs.some((t) => (t.kind.type === 'chat' || terminal(t)) && liveAgents.has(t.id))
    const attached = tabs.some((t) => terminal(t) && managed.some((row) => row.local === t.id))
    // Claude exits after each answer. Its chat stays in Agents, so it can still be kept.
    const chat = !model.quitAll && tabs.some((t) => t.kind.type === 'chat' && signals[t.id])
    const keep = (agent || attached || chat) && model.keep
    let body = model.body
    if (agent)
      body +=
        tabs.length === 1
          ? ' Closing stops the agent and may interrupt work in progress.'
          : ' Closing stops local agents and may interrupt work in progress.'
    if (attached) body += ' Hosted agents will stay on the Agent Host.'
    if (!agent && !attached && tabs.some((t) => terminal(t) && running.has(t.id)))
      body += ' A running command will be stopped.'
    if (tabs.some(unsentChat)) body += ' Unsent messages may be lost.'
    if (keep)
      body += ' ' + (model.keepHint || 'Keep running lets you return to these tabs from Agents.')
    if (model.quitAll && agent)
      body += ' Stop agents reopens their terminals at the same directories without resuming them.'
    const action = model.quitAll && agent
      ? 'Stop agents'
      : model.chatTab && agent ? 'Terminate agent' : model.action || 'Close'
    return { ...model, keep, body, action }
  }
  const select = (space) => {
    setOverview(false)
    // Picking the current workspace keeps its zoomed pane, as in GTK.
    if (space.id === layout.current) return
    setZoom(null)
    switchTo({ workspace: space.id })
    send({ op: 'select', workspace: space.id })
  }
  const menu = (e, items, kind = 'menu', browser) => {
    e.preventDefault()
    const r = e.currentTarget.getBoundingClientRect(),
      atPointer = e.type === 'contextmenu'
    const surface = ['workspace', 'tab', 'screen', 'transcript', 'chat-settings'].find((name) =>
      e.currentTarget.classList.contains(name),
    )
    setPopup({
      kind,
      browser,
      surface,
      fontSize: surface === 'chat-settings' ? document.defaultView.getComputedStyle(e.currentTarget).fontSize : undefined,
      fromPointer: atPointer && e.button === 2,
      previousFocus: kind === 'menu' ? document.activeElement : null,
      above: atPointer ? 0 : r.top - 3,
      x: atPointer ? e.clientX : r.left,
      y: atPointer ? e.clientY : r.bottom + 3,
      items,
    })
    return (next) => setPopup((open) => open?.items === items ? { ...open, items: next } : open)
  }
  const closeWorkspace = (x) =>
    confirmClose(workspaceTabs([x]), () => send({ op: 'closeWorkspace', workspace: x.id }), {
      title: 'Close workspace?',
      body: 'This will close “' + x.name + '” and all its tabs.',
      keep: () => send({ op: 'backgroundWorkspace', workspace: x.id }),
      keepHint: 'Keep running lets you reopen this workspace from Agents.',
    })
  const closePane = (node) => {
    if (panes.length === 1) return closeWorkspace(w)
    const tabs = node.content.surfaces
    const parkable = tabs.every((t) => ['terminal', 'chat'].includes(t.kind.type))
    confirmClose(tabs, () => send({ op: 'closePane', pane: node.id }), {
      title: 'Close pane?',
      body: 'This will close all tabs in this pane.',
      keep: parkable ? () => tabs.forEach((t) => send({ op: 'background', id: t.id })) : null,
    })
  }
  const closeTab = (node, t) => {
    const last = node.content.surfaces.length === 1
    if (last && panes.length === 1) return closeWorkspace(w)
    const close = () => send({ op: 'close', id: t.id })
    // The save/discard dialog already confirms closing a modified file.
    if (t.kind.type === 'editor' && dirty(t.id)) return protectTabs([t], close)()
    const chatTab = t.kind.type === 'chat'
    confirmClose([t], close, {
      chatTab,
      title: chatTab ? 'Close chat tab?' : 'Close tab?',
      body: 'This will close “' + t.title + '”' + (last ? ' and remove this pane.' : '.'),
      keep: () => send({ op: 'background', id: t.id }),
      keepHint: 'Keep running lets you reopen this tab from Agents.',
    })
  }
  const renameWorkspace = (x) =>
    setPopup({
      kind: 'edit',
      title: 'Rename workspace',
      body: 'Leave empty and click OK to return to automatic mode.',
      value: x.name,
      accept: (name) => send({ op: 'name', workspace: x.id, name }),
    })
  const renameTab = (t) =>
    setPopup({
      kind: 'edit',
      title: 'Rename tab',
      body: 'Leave empty and click OK to return to automatic mode.',
      value: t.title,
      accept: (title) => send({ op: 'rename', id: t.id, title }),
    })
  const copied = (kind, value) => {
    if (!value) return clipboardToast('Nothing to copy')
    copy(value)
    clipboardToast('Copied ' + kind + ': ' + value)
  }
  const copyLocation = (t, workspace) => {
    const remote = layout.ssh?.[t.id]
    const browser = t.kind.type === 'browser'
    const value = browser ? browserUrl(t) : remote ? remote.cwd : t.kind.cwd || t.kind.workspace_root
    if (!value && workspace)
      return copied('location', workspace.ssh?.host || workspace.ssh || workspace.cwd)
    copied(browser ? 'URL' : remote ? 'remote path' : 'path', value)
  }
  const fileItems = (t, workspace) => [
    ['Show in folder', () => send({ op: 'reveal', id: t.id })],
    ['Copy path', () => copyLocation(t, workspace)],
  ]
  const workspaceMenu = (e, x) => {
    if (e.target.closest('.tool, input, [contenteditable=true]')) return
    const nodes = leaves(x.root)
    const first = activeTab((x.id === current && nodes.find((p) => p.id === x.focus)) || nodes[0])
    const files = fileItems(first, x)
    menu(e, [
      ...creationItems,
      ['Rename workspace…', () => renameWorkspace(x), 'separator'],
      [
        'Change color…',
        () =>
          setPopup({
            kind: 'color',
            title: 'Workspace color',
            action: 'Select',
            value: x.color,
            accept: (color) => send({ op: 'color', workspace: x.id, color }),
          }),
      ],
      ['Close workspace', () => closeWorkspace(x), 'separator'],
      ['Close all workspaces', () => closeSpaces()],
      [...files[0], 'separator'],
      files[1],
    ])
  }
  const copySession = async (t) => {
    // A tab's layout UUID is never the native agent session ID.
    const agent = signals[t.id]
    const chat = t.kind.type === 'chat'
    const session = chat ? thread(t.id)?.sessionId : agent?.sessionId
    if (session?.trim()) return copied('session ID', session)
    if (!chat && agent?.name?.toLowerCase() === 'codex') {
      const id = visibleCodexSession(t.id, document)
      if (!id) {
        const match = await window.flowmux.service({ op: 'codexCopyCandidate', id: t.id }).catch(() => null)
        if (!match) return clipboardToast(statusHint)
        return setPopup({
          kind: 'alert',
          title: 'Copy matching Codex session ID?',
          body: match + '\n\nOne session in history matches this tab’s title and folder. ' +
            'To verify the current ID, open /status → Session.\n\n' + t.title + '\n' + t.kind.cwd,
          primary: true,
          action: 'Copy matching ID',
          accept: () => copied('session ID', match),
        })
      }
      return setPopup({
        kind: 'alert',
        title: 'Copy session ID from /status?',
        body:
          id +
          '\n\nThis ID is visible in this tab. If you switched conversations, run /status again to see the current ID.',
        primary: true,
        action: 'Copy displayed ID',
        accept: () => copied('session ID from /status', id),
      })
    }
    clipboardToast(chat || agent ? 'Session ID unavailable' : 'No agent')
  }
  const paneMenu = (e, pane, items) => {
    const t = activeTab(pane)
    const actions = tools(pane)
    menu(e, [
      ...items,
      ['View session flow', () => flow.current?.toggle(true)],
      ['Split Right', actions[1][2], t.kind.type === 'chat' ? 'separator' : undefined],
      ['Split Down', actions[2][2]],
      ['Copy path', () => copyLocation(t), 'separator'],
      ['Copy session ID', () => copySession(t)],
      ['Close Pane', () => closePane(pane), 'separator'],
    ])
  }
  const pasteTerminal = (t, term) =>
    requestAnimationFrame(() => {
      if (
        getSession(t.id)?.term === term &&
        term.element?.isConnected &&
        !document.querySelector('dialog[open]')
      ) {
        term.focus()
        window.flowmux.paste()
      }
    })
  const terminalMenu = (e, pane) => {
    const t = activeTab(pane)
    const session = getSession(t.id)
    if (!session) return
    const { term } = session
    const selection = session.selection()
    if (platform === 'win32') {
      e.preventDefault()
      e.stopPropagation()
      // Preserve keyboard menu access and Ctrl+right-click, including in TUIs.
      if (e.button === 2 && !e.ctrlKey) {
        term.focus()
        if (selection) {
          copy(selection)
          term.clearSelection()
        } else window.flowmux.paste()
        return
      }
    }
    paneMenu(e, pane, [
      ['Copy', () => selection && copy(selection)],
      ['Paste', () => pasteTerminal(t, term)],
      [
        'Fork session',
        signals[t.id]?.forkable
          ? () => {
              if ((document.querySelector('[data-pane="' + pane.id + '"]')?.clientWidth || 0) < 480)
                return setToast(
                  'Not enough space for a right split. Enlarge this pane before opening the session.',
                )
              send({
                op: 'forkTerminal',
                id: t.id,
                pane: pane.id,
                session: signals[t.id].sessionId,
              })
            }
          : null,
        'separator',
      ],
    ])
  }
  const tabMenu = (e, t) => {
    const targets = spaces.flatMap((x, i) =>
      x.id === current || w.ssh || x.ssh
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
      // GTK gives only terminal tabs the folder and session items (workspace_view.rs).
      ...(t.kind.type === 'terminal'
        ? [...fileItems(t), ['Copy session ID', () => copySession(t)]]
        : [['Copy URL', () => copyLocation(t)]]),
      ...(key ? [['Move to main window', () => moveToWindow(t.id, views[0], w.ssh)]] : []),
      ['Move', targets.length ? targets : null, targets.length ? '›' : ''],
    ])
  }
  const leaveReview = (node) =>
    setReviews((old) => {
      const next = new Set(old)
      for (const t of node.content.surfaces) next.delete(t.id)
      return next
    })
  const toggleReview = (node) =>
    reviews.has(node.content.active)
      ? leaveReview(node)
      : setReviews((old) => new Set(old).add(node.content.active))
  const tools = (node) => [
    [
      zoom ? 'Restore pane' : 'Maximize pane',
      zoom ? 'restore' : 'focus',
      () => {
        if (!zoom && leaves(w.root).length === 1) return setToast('Already full size')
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
      w.ssh ? null : () => addChat(node, w),
    ],
    [
      'Add browser tab',
      'web',
      () => send({ op: 'surface', pane: node.id, kind: 'browser', value: 'about:blank' }),
    ],
  ]
  const jump = (id) => {
    setZoom(null)
    setReviews((old) => new Set([...old].filter((x) => x !== id)))
    const target = surfaceWindow(views, id)
    activate(id)
    if (target && target.key !== key) send({ op: 'showWindow', workspace: target.key })
  }
  const unread = notices.filter((n) => !n.read)
  const openNotice = (n) => {
    setPopup(null)
    const row = n.instance && ui.hosted.find((x) => x.instance === n.instance)
    if (row) {
      setNotices((old) => old.map((x) => (x.instance === n.instance ? { ...x, read: true } : x)))
      return ui.openHosted(row)
    }
    if (!surfaceWindow(views, n.id)) return setToast('The source tab is no longer open.')
    setNotices((old) => old.map((x) => (x.id === n.id ? { ...x, read: true } : x)))
    jump(n.id)
  }
  const notifications = (e) => menu(e, null, 'notifications')
  const search = () => setPopup({ kind: 'output', title: 'Search all terminals',
    sources: all.filter((x) => x.t.kind.type === 'terminal') })
  // GTK's terminal-search opens the focused tab's own search: a terminal's,
  // a page's find bar, or the editor's search across files.
  const findHere = () => {
    if (!tab || reviews.has(tab.id)) return
    if (tab.kind.type === 'browser')
      return window.dispatchEvent(
        new CustomEvent('browser-key', { detail: { browser: tab.id, command: 'search' } }),
      )
    if (tab.kind.type === 'editor')
      return document
        .querySelector(`[data-pane="${p.id}"] iframe.editor:not(.markdown):not([hidden])`)
        ?.contentWindow?.flowmuxEditorHost?.receive({
          protocolVersion: 1,
          surfaceId: tab.id,
          type: 'show_workspace_search',
        })
    if (!layout.pids[tab.id]) return
    setFind(tab.id)
    requestAnimationFrame(() => document.querySelector('.focused .find-bar input')?.select())
  }
  // GTK's project commands: a terminal folder's cmux.json, typed into a terminal.
  const runProject = (id, c) => {
    const run = () =>
      window.flowmux
        .service({ op: 'runProjectCommand', id, command: c.id })
        .catch((e) => setToast(e.message))
    if (!c.confirm) return run()
    setPopup({
      kind: 'alert',
      title: 'Run command?',
      body: c.label + ': ' + c.run.join(' '),
      action: 'Run',
      primary: true,
      accept: run,
    })
  }
  // Use the same command targets for accelerator and palette activation.
  const actionFor = (id) => {
    if (id === 'command-palette') return palette
    if (id === 'new-window') return ui.newWindow
    if (id === 'new-workspace') return newWorkspace
    if (id === 'quit-app') return confirmWindow
    if (id === 'toggle-workspace-overview') return toggleOverview
    if (!p) return
    if (id === 'copy' || id === 'paste') {
      const term = getSession(tab.id)?.term
      if (!term) return
      if (id === 'paste') return () => pasteTerminal(tab, term)
      const selection = getSession(tab.id).selection()
      return selection ? () => copy(selection) : undefined
    }
    const tabs = p.content.surfaces
    const buttons = tools(p)
    const actions = {
      'new-surface': buttons[3][2],
      'new-browser-surface': buttons[5][2],
      'new-chat-surface': buttons[4][2],
      'split-right': buttons[1][2],
      'split-down': buttons[2][2],
      'toggle-pane-zoom': buttons[0][2],
      'terminal-search': ui.findHere,
      'open-diff-review': () => ui.toggleReview(p),
      'open-tig': () =>
        window.flowmux.service({ op: 'openTig', id: tab.id }).catch((e) => setToast(e.message)),
      'rename-active-workspace': () => renameWorkspace(w),
      'search-all-terminals': ui.search,
      'copy-pane-path': () => copyLocation(tab, w),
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
    if (id.startsWith('focus-')) run = () => ui.focusDirection(id.slice(6), p.content.active)
    return run
  }
  const palette = async () => {
    const id = tab?.kind.type === 'terminal' && tab.id
    const commands = id
      ? await window.flowmux.service({ op: 'projectCommands', id }).catch(() => [])
      : []
    setPopup({
      kind: 'palette',
      title: 'Command Palette',
      quickOpen: tab && !w.ssh && (() =>
        window.flowmux.service({ op: 'quickOpen', id: tab.id }).then((files) =>
          files.map((file) => [
            'File: ' + file.label,
            () => send({ op: 'surface', kind: 'editor', pane: p.id, value: file.path }),
          ]),
        )),
      items: [
        ['New Team Workspace', newTeam],
        ['New SSH Workspace', ssh],
        ['Open browser', actionFor('new-browser-surface'), labels['new-browser-surface']],
        ['New Agent…', newAgent],
        ['Options', () => show('Options')],
        ['Rename tab', tab && (() => renameTab(tab))],
        ['Reload config', () => window.flowmux.service({ op: 'options' })],
        ['Open unread notification', unread.length ? () => openNotice(unread.at(-1)) : null],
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
        ...shortcuts
          .filter(([action]) => action !== 'command-palette')
          .map(([action, name]) => [
            action === 'new-chat-surface' ? 'Add Chat' : name,
            actionFor(action),
            labels[action],
            action,
          ]),
        ...commands.map((c) => [c.label, () => runProject(id, c), '', c.id]),
      ],
    })
  }
  // The relay can exit before the Agent Host publishes its next lease.
  const available = hosted.filter((row) => !row.local || layout.pids[row.local])
  const managed = available.filter((row) => !row.shell)
  const ui = {
    recentEditor: editors.previous,
    tabLabel(t) {
      const agent = signals[t.id]
      return agent ? t.title + ' · ' + agentSummary(agent) : t.title
    },
    liveAgents,
    release,
    managed,
    hosted: available,
    openHosted(row, pane) {
      if (!row || !row.ready)
        return setToast("The agent's view changed. Choose its destination again.")
      if (row.local) return ui.focusAgent(row.local)
      const choices = destinations(views, layout.ssh)
      if (pane) {
        const dest = choices.find((d) => d.pane === pane)
        if (!dest) return setToast('Choose a local terminal pane.')
        return ui.attach(row.key, dest).catch((e) => setToast(e.message))
      }
      setPopup({
        kind: 'handoff',
        title: row.moving ? 'Move agent to…' : 'Open agent in…',
        row,
        choices,
        previousFocus: document.activeElement,
      })
    },
    async attach(key, dest) {
      const destination = dest ? { workspace: dest.workspace, pane: dest.pane } : null
      const id = await window.flowmux.service({ op: 'attachHosted', key, destination })
      if (id) jump(id)
    },
    document,
    windowKey: key,
    recentPanes: recentPanes.current,
    ssh: layout.ssh,
    offlineSsh: (id) => {
      const connection = layout.ssh?.[id]
      return !layout.pids[id] && (connection?.host ?? connection)
    },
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
      if (!source) return
      if (!zoom) return focusDirection(document, w, source, direction)
      // The other panes are laid out only after leaving the maximized view.
      setZoom(null)
      requestAnimationFrame(() => focusDirection(document, w, source, direction))
    },
    // Provider sessions shown by a tab of any window.
    sessions: views
      .flatMap((v) => [...v.spaces, ...v.background])
      .flatMap((space) =>
        workspaceTabs([space]).flatMap(({ id, kind }) => {
          const at = { surface: id, workspace: space.id }
          if (kind.type === 'chat')
            return [{ ...at, chat: true, provider: kind.agent, sessionId: thread(id)?.sessionId }]
          const live = kind.type === 'terminal' && signals[id]
          return live?.sessionId
            ? [{ ...at, provider: live.name, sessionId: live.sessionId, parentId: live.parentId }]
            : []
        }),
      ),
    resume: (s) => {
      const existing =
        s.sessionId &&
        workspaceTabs(views.flatMap((v) => [...v.spaces, ...v.background])).find(
          (t) => t.kind.agent === s.provider && thread(t.id)?.sessionId === s.sessionId,
        )
      if (existing) return jump(existing.id)
      startChat(s, { pane: p.id })
    },
    freshChat: (id) => setSignals((old) => presence(old, { presence: id })),
    panels,
    toggle,
    show,
    ask,
    renameFile(value, save) {
      setPopup({
        kind: 'edit',
        title: 'Rename',
        action: 'Rename',
        fieldLabel: 'Name',
        previousFocus: document.activeElement,
        value,
        save,
      })
    },
    confirm,
    inform: (title, body) =>
      setPopup({ kind: 'alert', title, body, alert: true, primary: true, action: 'Close', accept: () => {} }),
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
    copied,
    teamTasks,
    recipients: all.filter(
      (x) => x.t.kind.type === 'chat' || (w?.team && x.w === w && teamTasks.agents[x.t.id]),
    ),
    chats: all.filter((x) => x.t.kind.type === 'chat'),
    agents: all
      .filter(({ t }) => !managed.some((row) => row.local === t.id))
      .filter(
        ({ t, w, p }) =>
          signals[t.id] ||
          (w.background &&
            (['terminal', 'chat'].includes(t.kind.type) ||
              (w.focus === p.id && p.content.active === t.id))),
      )
      .map((x) => ({
        ...x,
        tokens: bar && options.usage_bar_enabled !== false && thread(x.t.id)?.tokens,
        agent: signals[x.t.id]
          ? { ...signals[x.t.id], seen: !unread.some((n) => n.id === x.t.id) }
          : {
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
    reviews,
    loadErrors,
    zoom,
    tools,
    menu,
    closeWorkspace,
    closePane,
    closeTab,
    select,
    renameTab,
    paneMenu,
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
    leaveReview,
    overview: toggleOverview,
  }
  // On Windows even a quota lookup launches codex.cmd. Keep terminal-only startup quiet.
  const showLimits =
    platform !== 'win32' ||
    plans != null ||
    ui.chats.length > 0 ||
    Object.values(options.usage_bar_pins || {}).some((pins) => pins?.length)
  return (
    <>
      <Keyboard ui={ui} actionFor={actionFor} overview={overview} reset={() => setOverview(false)} />
      <Sidebar ui={ui} />
      <main>
        <header>{overview ? 'Workspace overview mode' : windowTitle}</header>
        {w?.ssh && (
          <SshBar
            layout={layout}
            w={w}
            panes={panes}
            jump={jump}
            open={() =>
              setPopup({
                kind: 'ssh-ports',
                title: 'SSH Ports — local browser preview',
                workspace: w.id,
              })
            }
          />
        )}
        {w && <SessionFlow ref={flow} key={w.id} ui={ui} tab={tab} />}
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
                  moveToWindow(id, layout)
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
        {bar && ui.agents.length + managed.length > 0 && <Agents ui={ui} bar />}
        {options.usage_bar_enabled !== false && showLimits && (
          <PinnedLimits options={options} plans={plans} setPlans={setPlans} />
        )}
      </main>
      {overview && (
        <Overview
          document={document}
          windowKey={key}
          spaces={spaces}
          current={layout.current}
          select={select}
          close={closeWorkspace}
          exit={() => setOverview(false)}
        />
      )}
      {popup?.kind === 'usage' && (
        <UsagePopover options={options} plans={plans} setPlans={setPlans} close={() => setPopup(null)} />
      )}
      {popup && popup.kind !== 'usage' && (
        <Popup
          key={page?.id ?? popup.kind}
          model={popup.closeTabs ? closeDialog(popup) : popup}
          close={() => setPopup(null)}
          onCancel={() => {
            if (pagePopup) return pagePopup.cancel()
            menuFocus.current = popup.previousFocus
            setPopup(null)
          }}
        >
          {popup.kind === 'handoff' ? (
            <Destination ui={ui} model={popup} close={() => setPopup(null)} />
          ) : popup.kind === 'ssh-ports' ? (
            <SshPorts workspace={popup.workspace} close={() => setPopup(null)} />
          ) : popup.kind === 'office' ? (
            <Office ui={ui} close={() => setPopup(null)} />
          ) : popup.kind === 'agent' ? (
            <AgentPicker
              mode={popup.mode}
              open={popup.open}
              openChat={popup.openChat}
              cwd={popup.cwd}
              workspace={popup.workspace}
              retitle={
                popup.chatTitle && (() => setPopup((o) => o && { ...o, title: o.chatTitle }))
              }
              toast={ui.toast}
              fail={(title, body) =>
                setPopup({ kind: 'alert', title, body, alert: true, accept: () => {} })
              }
              close={() => setPopup(null)}
            />
          ) : popup.kind === 'feature' ? (
            <Options options={options} release={release} close={() => setPopup(null)} />
          ) : popup.kind === 'output' ? (
            <OutputSearch sources={popup.sources} jump={jump} close={() => setPopup(null)} />
          ) : popup.kind === 'downloads' ? (
            <Downloads {...popup.browser} />
          ) : popup.kind === 'bookmarks' ? (
            <Bookmarks {...popup.browser} close={() => setPopup(null)} />
          ) : popup.kind === 'welcome' ? (
            <Welcome labels={labels} close={() => setPopup(null)} />
          ) : popup.signIn ? (
            <SignIn accept={popup.signIn} cancel={popup.cancel} />
          ) : popup.kind === 'notifications' ? (
            <Inbox items={notices} spaces={spaces} update={setNotices} open={openNotice} />
          ) : null}
        </Popup>
      )}
      {(error || toast) && (
        <div role="alert" className={!error && toast?.clipboard ? 'clipboard-toast' : 'app-toast'}>
          {error || toast.message}
        </div>
      )}
    </>
  )
}
// GTK workspace_overview.rs: one card per workspace, arrow keys between
// cards, Enter opens, Escape returns focus to where it was.
function BrowserPreview({ tab, windowKey }) {
  const ref = React.useRef(null)
  const [src, setSrc] = useState()
  useEffect(() => {
    const target = ref.current
    let active = true
    const observer = new target.ownerDocument.defaultView.IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) return
      observer.disconnect()
      window.flowmux.service({ op: 'browser', id: tab.id, window: windowKey, action: 'thumbnail' })
        .then((image) => {
          if (!active || !image?.length) return
          setSrc(image)
        }).catch(() => {})
    })
    observer.observe(target)
    return () => {
      active = false
      observer.disconnect()
    }
  }, [tab.id, windowKey])
  return <div className="mini-browser" ref={ref}>{src ? <img src={src} alt="" /> : browserUrl(tab)}</div>
}
function Miniature({ node, windowKey }) {
  if (node.kind === 'leaf') {
    const t = activeTab(node)
    const chat = t.kind.type === 'chat' && thread(t.id)
    return (
      <div className="mini-pane" data-kind={t.kind.type}>
        <span>{t.title}</span>
        {t.kind.type === 'terminal' && <TerminalPreview key={t.id} id={t.id} />}
        {chat && (
          <div className="mini-chat">
            {chat.messages.slice(-6).map((m, i) => (
              <div key={i} className={m.own ? 'question' : ''}>{m.body?.slice(-350)}</div>
            ))}
            {chat.partial && <div>{chat.partial.slice(-350)}</div>}
          </div>
        )}
        {t.kind.type === 'browser' && <BrowserPreview key={t.id} tab={t} windowKey={windowKey} />}
        {t.kind.type === 'editor' && <pre>{editorPreview(t.id)}</pre>}
      </div>
    )
  }
  const share = (r) => ({ flex: r + ' 1 0' })
  return (
    <div className={'mini-split ' + (node.direction === 'vertical' ? 'row' : 'column')}>
      <div style={share(node.ratio)}>
        <Miniature node={node.first} windowKey={windowKey} />
      </div>
      <div style={share(1 - node.ratio)}>
        <Miniature node={node.second} windowKey={windowKey} />
      </div>
    </div>
  )
}
// A detached window renders the overview into its own document.
function Overview({ document, windowKey, spaces, current, select, close, exit }) {
  const grid = React.useRef(null)
  const before = React.useRef(document.activeElement)
  useLayoutEffect(() => {
    const cards = [...(grid.current?.querySelectorAll('.card > button:first-child') ?? [])]
    ;(cards[spaces.findIndex((x) => x.id === current)] ?? cards[0])?.focus()
    const previous = before.current
    return () => {
      if (previous?.isConnected && previous !== document.body) previous.focus({ preventScroll: true })
    }
  }, [])
  useEffect(() => {
    if (!spaces.length) exit()
  }, [spaces.length])
  const move = (e) => {
    const step = { ArrowLeft: -1, ArrowRight: 1 }[e.key]
    const columns = document.defaultView
      .getComputedStyle(grid.current)
      .gridTemplateColumns.split(' ').length
    const delta = step ?? { ArrowUp: -columns, ArrowDown: columns }[e.key]
    if (!delta) return
    const cards = [...grid.current.querySelectorAll('.card > button:first-child')]
    const i = cards.indexOf(document.activeElement)
    const next = cards[Math.max(0, Math.min(cards.length - 1, (i < 0 ? 0 : i) + delta))]
    e.preventDefault()
    next?.focus()
  }
  return (
    <div className="overview" role="dialog" aria-label="Workspace overview">
      <h2>
        {spaces.length} Workspace{spaces.length === 1 ? '' : 's'}
      </h2>
      <Tool name="x" label="Close" title="Close overview (Esc)" run={exit} />
      {spaces.length ? (
        <div ref={grid} onKeyDown={move}>
          {spaces.map((x) => (
            <div key={x.id} className={'card' + (x.id === current ? ' active' : '')}>
              <button onClick={() => select(x)} title={x.name}>
                <div className="mini" aria-hidden="true">
                  <Miniature node={x.root} windowKey={windowKey} />
                </div>
                <span>{x.name.length > 36 ? x.name.slice(0, 17) + '…' + x.name.slice(-18) : x.name}</span>
              </button>
              <Tool name="x" label={'Close ' + x.name} run={() => close(x)} />
            </div>
          ))}
        </div>
      ) : (
        <p>No workspaces</p>
      )}
    </div>
  )
}
function Keyboard({ ui, actionFor, overview, reset }) {
  useLayoutEffect(() => {
    const { document } = ui
    function key(e) {
      if (composing(e)) return
      const id = shortcut(e, ui.options)
      if (
        (ui.popup?.kind === 'usage' && id === 'toggle-usage-popover') ||
        (ui.popup?.kind === 'office' && id === 'toggle-agent-office')
      ) {
        e.preventDefault()
        ui.show(ui.popup.title)
        return
      }
      if (ui.popup) return
      if (rootPaste(e)) return
      if (
        e.target.closest?.('.file-row') &&
        (fileClipboard(e) ||
          (e.ctrlKey && e.shiftKey && !e.altKey && !e.metaKey && e.key.toLowerCase() === 'k'))
      )
        return
      // Shortcuts keep working in the overview, as in GTK; most leave it first.
      if (overview) {
        if (e.key === 'Escape' || id === 'toggle-workspace-overview') {
          e.preventDefault()
          e.stopImmediatePropagation()
          reset()
          return
        }
        if (!id) return
        reset()
      }
      if (!id) return
      // Clipboard accelerators belong to the focused terminal, editor or page.
      if (id === 'copy' || id === 'paste') return
      // In a chat's text fields, Shift+arrow chords select text, as in the editor.
      if (
        ['next-surface', 'prev-surface'].includes(id) &&
        e.shiftKey &&
        ['ArrowLeft', 'ArrowRight'].includes(e.key) &&
        e.target.selectionStart != null &&
        e.target.closest('.conversation')
      )
        return
      const run = actionFor(id)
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
