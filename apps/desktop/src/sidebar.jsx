// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useRef, useLayoutEffect } from 'react'
import { acceptDrop } from './windows'
import { Agents, AgentLabel, agentSummary, highlights, hostedAgent } from './agents'
import { Icon, Tool } from './icons'
import { leaves, move } from './panes'
import { sidebarDetails, shorten, focusedTitle } from '../sidebar-details.cjs'
const { send } = window.flowmux
export default function Sidebar({ ui }) {
  const document = ui.document
  const rank = new Map(ui.recentPanes.map((id, index) => [id, index]))
  if (ui.p) rank.set(ui.p.id, -1)
  const agents = new Map(ui.agents.map(({ t, agent }) => [t.id, agent]))
  for (const row of ui.managed) {
    if (row.local) agents.set(row.local, hostedAgent(row))
  }
  const current = useRef(null)
  useLayoutEffect(() => {
    current.current?.scrollIntoView({ block: 'nearest' })
  }, [ui.w?.id])
  return (
    <aside>
      <header>
        <Tool name="plus" label="New workspace" run={ui.newWorkspace} />
        <Tool
          name="dropdown"
          label="Workspace creation options"
          run={(e) => ui.menu(e, ui.creationItems)}
        />
        <strong>Workspaces</strong>
        <button
          className={'tool bell' + (ui.notices.length ? ' unread' : '')}
          title="Notifications"
          aria-label="Notifications"
          onClick={(e) => ui.notifications(e)}
        >
          <Icon name="bell" />
        </button>
      </header>
      <div
        className="workspaces"
        role="list"
        aria-label="Workspaces"
        onContextMenu={(e) => {
          // Rows have their own menu; the empty area offers workspace creation as in GTK.
          if (!e.target.closest('.workspace')) ui.menu(e, ui.creationItems)
        }}
        onKeyDown={(e) => {
          // GTK's ListBox moves between rows with the arrow keys; Enter activates.
          if (!e.target.matches('.ws-target') || e.altKey || e.ctrlKey || e.metaKey) return
          const rows = [...e.currentTarget.querySelectorAll('.ws-target')]
          const i = rows.indexOf(e.target)
          const next = { ArrowUp: i - 1, ArrowDown: i + 1, Home: 0, End: rows.length - 1 }[e.key]
          if (next === undefined) return
          e.preventDefault()
          rows[Math.max(0, Math.min(rows.length - 1, next))].focus()
        }}
      >
        {ui.spaces.map((w, index) => {
          const panes = leaves(w.root)
          const { entries, overflow, paths } = sidebarDetails(panes, agents, rank, ui.ssh)
          const title = focusedTitle(w.name, panes.find((p) => p.id === w.focus) || panes[0], paths)
          const focused = ui.w?.id === w.id
          return (
            <div
              key={w.id}
              role="listitem"
              data-workspace={w.id}
              className={'workspace' + (focused ? ' active' : '')}
              style={{ '--stripe': w.color }}
              ref={focused ? current : null}
              draggable
              onDragStart={(e) => {
                e.dataTransfer.setData('application/x-flowmux-workspace', w.id)
                e.dataTransfer.effectAllowed = 'move'
              }}
              onContextMenu={(e) => ui.workspaceMenu(e, w)}
              onDragOver={(e) => {
                e.preventDefault()
                const rect = e.currentTarget.getBoundingClientRect()
                e.currentTarget.dataset.position = e.dataTransfer.types.includes(
                  'application/x-flowmux-workspace',
                )
                  ? e.clientY < rect.y + rect.height / 2
                    ? 'before'
                    : 'after'
                  : 'over'
              }}
              onDragLeave={(e) => {
                if (!e.currentTarget.contains(e.relatedTarget))
                  delete e.currentTarget.dataset.position
              }}
              onDragEnd={() => {
                for (const el of document.querySelectorAll('.workspace[data-position]'))
                  delete el.dataset.position
              }}
              onDrop={(e) => {
                e.preventDefault()
                delete e.currentTarget.dataset.position
                const workspace = e.dataTransfer.getData('application/x-flowmux-workspace')
                const from = ui.spaces.findIndex((item) => item.id === workspace)
                if (from !== -1 && from !== index) {
                  const rect = e.currentTarget.getBoundingClientRect()
                  const after = e.clientY >= rect.top + rect.height / 2
                  send({
                    op: 'reorder',
                    workspace,
                    // Local rows can be interleaved with detached workspaces in the host.
                    index: ui.positions.get(
                      ui.spaces[index + Number(after) - Number(from < index)].id,
                    ),
                  })
                }
                const id = e.dataTransfer.getData('application/x-flowmux-tab')
                if (id) acceptDrop(id)
                if (id)
                  move(
                    id,
                    w.focus,
                    leaves(w.root).find((p) => p.id === w.focus).content.surfaces.length,
                  )
              }}
            >
              {/* As GTK's ListBoxRow, the whole row is one target; its agent and
                  path lines are labels covered by this button, which shows their
                  full paths. */}
              <button
                className={
                  'ws-target' +
                  (highlights(ui.options, 'workspace') &&
                  ui.notices.some((x) => x.workspace === w.id)
                    ? ' attention'
                    : '')
                }
                aria-current={focused}
                title={
                  [
                    w.name,
                    title,
                    ...entries.flatMap(({ t, agent }) => [agentSummary(agent), t.kind.cwd]),
                    ...paths.map((x) => x.title),
                  ]
                    .filter(Boolean)
                    .join('\n') || undefined
                }
                onClick={() => ui.select(w)}
              >
                {w.team && <span className="ws-team">Team</span>}
                <strong>{w.name}</strong>
                {ui.notices.some((x) => x.workspace === w.id) && (
                  <i className="notice-dot" aria-label="Unread" />
                )}
                {title && <span className="ws-title">{title}</span>}
              </button>
              {entries.map(({ t, agent }, i) => (
                <div key={t.id} className="ws-agent">
                  <AgentLabel agent={agent} overflow={i === entries.length - 1 ? overflow : 0} />
                  <span className="path">{agentSummary(agent)}</span>
                  <span className="path">{shorten(t.kind.cwd)}</span>
                </div>
              ))}
              {paths.map(({ id, text }) => (
                <div key={id} className="ws-path">
                  {text}
                </div>
              ))}
              <Tool name="x" label={'Close workspace ' + w.name} run={() => ui.closeWorkspace(w)} />
            </div>
          )
        })}
      </div>
      {!ui.bar && ui.agents.length + ui.managed.length > 0 && <Agents ui={ui} />}
      {(ui.release.show || ui.release.installed) && (
        <ReleaseBanner release={ui.release} toast={ui.toast} />
      )}
      <nav aria-label="Workspace actions">
        <Tool label="Options" name="gear" run={() => ui.show('Options')} />
        <div className="nav-items" onWheel={(e) => (e.currentTarget.scrollLeft += e.deltaY)}>
          <Tool label="Agents bar" name="list" run={ui.toggleBar} pressed={ui.bar} />
          <Tool label="Session Flow" name="flow" run={() => ui.toggle('Session Flow')} />
          <Tool
            label="AI usage"
            name="usage"
            run={(e) => {
              e.preventDefault()
              ui.show('AI usage')
            }}
          />
          <Tool
            label="Toggle Code Review"
            name="diff"
            run={ui.p ? () => ui.toggleReview(ui.p) : null}
          />
          <Tool label="Workspace overview" name="grid" run={ui.overview} />
          <Tool label="Worktrees" name="branch" run={() => ui.toggle('Worktrees')} />
          <Tool label="File browser" name="folder" run={() => ui.toggle('File browser')} />
          <Tool label="Search all terminals" name="search" run={ui.search} />
          <Tool label="Agent sessions" name="reset" run={() => ui.toggle('Agent sessions')} />
        </div>
      </nav>
      <PanelGrip />
    </aside>
  )
}

export function PanelGrip({ files = false }) {
  const handle = useRef(null)
  const direction = files ? -1 : 1
  const storage = files ? 'filesWidth' : 'sidebar'
  useLayoutEffect(() => {
    const grip = handle.current
    if (files) grip.parentElement.style.flexBasis = localStorage.getItem(storage) || ''
    measure(grip)
  }, [files, storage])
  function measure(grip) {
    const panel = grip.parentElement
    const view = grip.ownerDocument.defaultView
    const style = view.getComputedStyle(panel)
    const min = Math.round(parseFloat(style.minWidth))
    // Files has a percentage limit within the work area, which excludes the sidebar.
    const max = files
      ? Math.max(min, Math.round(panel.parentElement.clientWidth * parseFloat(style.maxWidth) / 100))
      : view.innerWidth - 285
    const width = panel.offsetWidth
    grip.setAttribute('aria-valuemin', min)
    grip.setAttribute('aria-valuemax', max)
    grip.setAttribute('aria-valuenow', width)
    return { min, max, width }
  }
  function adjust(grip, { min, max, width }, delta) {
    const next = Math.round(Math.max(min, Math.min(max, width + delta)))
    if (files) grip.parentElement.style.flexBasis = next + 'px'
    else grip.ownerDocument.documentElement.style.setProperty('--side', next + 'px')
    grip.setAttribute('aria-valuenow', next)
    return next + 'px'
  }
  function resize(e) {
    if (e.button !== 0) return
    const grip = e.currentTarget
    const initial = measure(grip)
    const start = e.clientX
    let width
    grip.setPointerCapture(e.pointerId)
    grip.onpointermove = (event) => {
      width = adjust(grip, initial, direction * (event.clientX - start))
    }
    grip.onlostpointercapture = () => {
      grip.onpointermove = null
      if (width) localStorage.setItem(storage, width)
    }
  }
  function key(e) {
    const step = {
      ArrowLeft: -16 * direction,
      ArrowRight: 16 * direction,
      Home: -Infinity,
      End: Infinity,
    }[e.key]
    if (!step || e.altKey || e.ctrlKey || e.metaKey) return
    e.preventDefault()
    const grip = e.currentTarget
    const width = adjust(grip, measure(grip), step)
    localStorage.setItem(storage, width)
  }
  return (
    <div
      ref={handle}
      className="sidebar-grip"
      role="separator"
      tabIndex={0}
      aria-label={files ? 'Resize file browser' : 'Resize side panel'}
      aria-orientation="vertical"
      onFocus={(e) => measure(e.currentTarget)}
      onKeyDown={key}
      onPointerDown={resize}
    />
  )
}

export const installing = (release) =>
  release.installing < 100 ? 'Downloading update… ' + release.installing + '%' : 'Installing update…'
export const installed = (release) =>
  'Flowmux ' + release.installed + ' is installed. Quit and reopen Flowmux to use it.'

function ReleaseBanner({ release, toast }) {
  const [dismissed, dismiss] = React.useState(null)
  const act = (action) =>
    window.flowmux
      .service({ op: 'release', action, target: release.available })
      .then((file) => typeof file === 'string' && file && toast('Opened the verified installer at ' + file))
      .catch((e) => toast(e.message))
  if (release.installing != null)
    return (
      <div className="release-banner">
        <strong role="status">{installing(release)}</strong>
        <progress aria-label="Update progress" max="100" value={release.installing} />
      </div>
    )
  if (!release.show)
    return dismissed === release.installed ? null : (
      <div className="release-banner">
        <strong role="status">{installed(release)}</strong>
        <div className="row">
          <button onClick={() => dismiss(release.installed)}>Dismiss</button>
        </div>
      </div>
    )
  return (
    <div className="release-banner">
      <strong role="status">Flowmux {release.available} is available</strong>
      <div className="row">
        {release.canInstall ? (
          <button
            disabled={release.checking}
            title={
              release.inApp
                ? 'Download the signed release. The next launch uses it.'
                : 'Download the signed release and open its installer'
            }
            onClick={() => act('install')}
          >
            Update
          </button>
        ) : (
          <button
            disabled={release.checking}
            title="View release notes and downloads"
            onClick={() => act('open')}
          >
            Open release page
          </button>
        )}
        <button disabled={release.checking} title="Skip this version" onClick={() => act('ignore')}>
          Not now
        </button>
      </div>
    </div>
  )
}
