// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useRef, useLayoutEffect } from 'react'
import { acceptDrop } from './windows'
import { Agents, AgentLabel, statusText } from './agents'
import { Icon, Tool } from './icons'
import { leaves, move } from './panes'
import { sidebarDetails, shorten } from '../sidebar-details.cjs'
const { send } = window.flowmux
// One refresh cycle per window, independent of PTY output and tab activity.
// A badge belongs to the workspace root even when a shell changes directory.
function usePullRefresh(document) {
  const [epoch, tick] = React.useReducer((n) => n + 1, 0)
  React.useEffect(() => {
    const view = document.defaultView
    const refresh = () => {
      if (!document.hidden) tick()
    }
    const timer = view.setInterval(refresh, 300000)
    view.addEventListener('focus', refresh)
    document.addEventListener('visibilitychange', refresh)
    return () => {
      view.clearInterval(timer)
      view.removeEventListener('focus', refresh)
      document.removeEventListener('visibilitychange', refresh)
    }
  }, [document])
  return epoch
}
function LinkedPull({ id, document, epoch, focused, select }) {
  const [pr, setPull] = React.useState(null)
  React.useEffect(() => {
    if (document.hidden) return
    let disposed = false
    window.flowmux
      .service({ op: 'linkedPull', workspace: id })
      .catch(() => null)
      .then((result) => {
        if (!disposed)
          setPull((old) =>
            old?.number === result?.number && old?.state === result?.state ? old : result,
          )
      })
    return () => {
      disposed = true
    }
  }, [document, id, epoch, focused])
  if (!pr) return null
  return (
    <button
      className="ws-path ws-pr"
      data-state={pr.state}
      aria-label={'Pull request #' + pr.number + ' · ' + pr.state}
      onClick={select}
    >
      #{pr.number}
    </button>
  )
}
export default function Sidebar({ ui }) {
  const document = ui.document
  const epoch = usePullRefresh(document)
  const rank = new Map(ui.recentPanes.map((id, index) => [id, index]))
  if (ui.p) rank.set(ui.p.id, -1)
  const agents = new Map()
  for (const entry of ui.agents) {
    if (!agents.has(entry.w)) agents.set(entry.w, [])
    agents.get(entry.w).push(entry)
  }
  const current = useRef(null)
  useLayoutEffect(() => {
    current.current?.scrollIntoView({ block: 'nearest' })
  }, [ui.w?.id])
  function resize(e) {
    const target = e.currentTarget
    target.setPointerCapture(e.pointerId)
    target.onpointermove = (event) => {
      const width = Math.max(160, Math.min(document.defaultView.innerWidth - 285, event.clientX))
      document.documentElement.style.setProperty('--side', width + 'px')
    }
    target.onlostpointercapture = () => {
      target.onpointermove = null
      localStorage.setItem('sidebar', document.documentElement.style.getPropertyValue('--side'))
    }
  }
  return (
    <aside>
      <header>
        <Tool name="plus" label="New workspace" run={ui.newWorkspace} />
        <Tool
          name="down"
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
        onContextMenu={(e) => {
          // Rows have their own menu; the empty area offers workspace creation as in GTK.
          if (!e.target.closest('.workspace')) ui.menu(e, ui.creationItems)
        }}
      >
        {ui.spaces.map((w, index) => {
          const { entries, overflow, paths } = sidebarDetails(
            leaves(w.root),
            agents.get(w) || [],
            rank,
            ui.ssh,
          )
          const focused = ui.w?.id === w.id
          return (
            <div
              key={w.id}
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
              <button className="ws-target" aria-current={focused} onClick={() => ui.select(w)}>
                {w.team && <span className="ws-team">Team</span>}
                <strong>{w.name}</strong>
                {ui.notices.some((x) => x.workspace === w.id) && (
                  <i className="notice-dot" aria-label="Unread" />
                )}
              </button>
              {entries.map(({ t, agent }, i) => (
                <button
                  key={t.id}
                  className="ws-agent"
                  aria-current={focused && ui.p?.content.active === t.id}
                  onClick={() => ui.jump(t.id)}
                >
                  <AgentLabel agent={agent} overflow={i === entries.length - 1 ? overflow : 0} />
                  <span className="path">{statusText[agent.status]}</span>
                  <span className="path" title={t.kind.cwd}>
                    {shorten(t.kind.cwd)}
                  </span>
                </button>
              ))}
              {paths.map(({ id, title, text }) => (
                <button key={id} className="ws-path" title={title} onClick={() => ui.select(w)}>
                  {text}
                </button>
              ))}
              {!w.ssh && (
                <LinkedPull
                  key={w.cwd}
                  id={w.id}
                  document={document}
                  epoch={epoch}
                  focused={focused}
                  select={() => ui.select(w)}
                />
              )}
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
          <Tool label="AI usage" name="usage" run={() => ui.show('AI usage')} />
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
      <div className="sidebar-grip" role="separator" onPointerDown={resize} />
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
        <button disabled={release.checking} onClick={() => act('open')}>
          Open release page
        </button>
        <button disabled={release.checking} title="Skip this version" onClick={() => act('ignore')}>
          Not now
        </button>
      </div>
    </div>
  )
}
