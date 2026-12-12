// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useRef, useLayoutEffect } from 'react'
import { acceptDrop } from './windows'
import { Agents, AgentLabel, statusText } from './agents'
import { Icon, Tool } from './icons'
import { leaves, move } from './panes'
const { send } = window.flowmux
export default function Sidebar({ ui }) {
  const document = ui.document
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
      <div className="workspaces">
        {ui.spaces.map((w, index) => {
          const tabs = leaves(w.root).flatMap((p) => p.content.surfaces)
          const entries = ui.agents.filter((x) => x.w === w)
          const paths = [
            ...new Set(tabs.filter((t) => !entries.some((x) => x.t === t)).map((t) => t.kind.cwd)),
          ]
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
                <strong>{w.name}</strong>
                {ui.notices.some((x) => x.workspace === w.id) && (
                  <i className="notice-dot" aria-label="Unread" />
                )}
              </button>
              {entries.map(({ t, agent }) => (
                <button
                  key={t.id}
                  className="ws-agent"
                  aria-current={focused && ui.p?.content.active === t.id}
                  onClick={() => ui.jump(t.id)}
                >
                  <AgentLabel agent={agent} />
                  <span className="path">{statusText[agent.status]}</span>
                  <span className="path" title={t.kind.cwd}>
                    {t.kind.cwd}
                  </span>
                </button>
              ))}
              {paths.map((path) => (
                <button key={path} className="ws-path" title={path} onClick={() => ui.select(w)}>
                  {path}
                </button>
              ))}
              <Tool name="x" label={'Close workspace ' + w.name} run={() => ui.closeWorkspace(w)} />
            </div>
          )
        })}
      </div>
      {!ui.bar && ui.agents.length > 0 && <Agents ui={ui} />}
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
