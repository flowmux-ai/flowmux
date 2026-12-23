// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useRef, useLayoutEffect } from 'react'
import { acceptDrop } from './windows'
import { Agents, AgentLabel, agentSummary, highlights } from './agents'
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
    if (row.local) agents.set(row.local, { name: row.provider, status: 'running' })
  }
  const current = useRef(null)
  useLayoutEffect(() => {
    current.current?.scrollIntoView({ block: 'nearest' })
  }, [ui.w?.id])
  const least = (grip) =>
    parseFloat(document.defaultView.getComputedStyle(grip.parentElement).minWidth)
  function resize(e) {
    const target = e.currentTarget
    const min = least(target)
    target.setPointerCapture(e.pointerId)
    target.onpointermove = (event) => {
      const width = Math.max(min, Math.min(document.defaultView.innerWidth - 285, event.clientX))
      document.documentElement.style.setProperty('--side', width + 'px')
    }
    target.onlostpointercapture = () => {
      target.onpointermove = null
      localStorage.setItem('sidebar', document.documentElement.style.getPropertyValue('--side'))
    }
  }
  // Report the width to assistive technology, and move a focused grip with the arrow keys.
  function value(grip, width = grip.parentElement.offsetWidth) {
    grip.setAttribute('aria-valuemin', Math.round(least(grip)))
    grip.setAttribute('aria-valuemax', document.defaultView.innerWidth - 285)
    grip.setAttribute('aria-valuenow', width)
  }
  function key(e) {
    const step = { ArrowLeft: -16, ArrowRight: 16, Home: -Infinity, End: Infinity }[e.key]
    if (!step || e.altKey || e.ctrlKey || e.metaKey) return
    e.preventDefault()
    const max = document.defaultView.innerWidth - 285
    const width = Math.max(least(e.currentTarget), Math.min(max, e.currentTarget.parentElement.offsetWidth + step))
    document.documentElement.style.setProperty('--side', width + 'px')
    localStorage.setItem('sidebar', width + 'px')
    value(e.currentTarget, width)
  }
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
      {ui.release.show && <ReleaseBanner release={ui.release} toast={ui.toast} />}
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
      <div
        className="sidebar-grip"
        role="separator"
        tabIndex={0}
        aria-label="Resize side panel"
        aria-orientation="vertical"
        onFocus={(e) => value(e.currentTarget)}
        onKeyDown={key}
        onPointerDown={resize}
      />
    </aside>
  )
}

function ReleaseBanner({ release, toast }) {
  const act = (action) =>
    window.flowmux
      .service({ op: 'release', action, target: release.available })
      .catch((e) => toast(e.message))
  return (
    <div className="release-banner">
      <strong role="status">Flowmux {release.available} is available</strong>
      <div className="row">
        <button
          disabled={release.checking}
          title="View release notes and downloads"
          onClick={() => act('open')}
        >
          Open release page
        </button>
        <button disabled={release.checking} title="Skip this version" onClick={() => act('ignore')}>
          Not now
        </button>
      </div>
    </div>
  )
}
