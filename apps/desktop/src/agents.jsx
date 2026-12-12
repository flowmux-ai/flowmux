// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState, useEffect, useRef, useLayoutEffect } from 'react'
import { Icon, Tool } from './icons'
const lastScroll = { bar: 0, list: 0 }
const sorts = [
  'Sort: input, failures, results, then activity',
  'Sort: workspace order',
  'Sort: recently finished first',
  'Sort: longest finished first',
]
const priority = { blocked: 0, done: 1, working: 2, idle: 3, unknown: 4 }
const statusText = {
  blocked: 'Needs input',
  done: 'Done',
  working: 'Working',
  idle: 'Idle',
  unknown: 'Unknown',
}
export function presence(old, event) {
  const { presence: id, name, status } = event
  if ((!name && !old[id]) || (old[id]?.name === name && old[id].status === (status || 'unknown')))
    return old
  const next = { ...old }
  if (name) next[id] = { name, status: status || 'unknown', since: Date.now() }
  else delete next[id]
  return next
}
function compare(a, b, order) {
  const left = a.agent,
    right = b.agent
  if (order === 1) return 0
  if (order === 0) return priority[left.status] - priority[right.status]
  const finished = (x) => ['idle', 'done'].includes(x.status)
  if (finished(left) && finished(right)) return (order === 2 ? -1 : 1) * (left.since - right.since)
  return Number(finished(right)) - Number(finished(left))
}
export function AgentLabel({ agent }) {
  return (
    <span className="agent-label" data-state={agent.status}>
      <Icon
        name={
          agent.status === 'blocked'
            ? 'alert'
            : agent.status === 'working'
              ? 'play'
              : agent.status === 'done'
                ? 'check'
                : 'term'
        }
      />
      <strong>{agent.name}</strong>
      <small>{statusText[agent.status]}</small>
    </span>
  )
}
function elapsed(since, now) {
  const seconds = Math.floor(Math.max(0, now - since) / 1000)
  if (seconds < 60) return seconds + 's'
  if (seconds < 3600) return Math.floor(seconds / 60) + 'm'
  return Math.floor(seconds / 3600) + 'h'
}
export function Agents({ ui, bar = false }) {
  const [order, setOrder] = useState(() => Number(localStorage.getItem('agentSort')) || 0)
  const [now, setNow] = useState(Date.now)
  const root = useRef()
  const active = ui.p.content.active
  useLayoutEffect(() => {
    const list = root.current.querySelector('.agent-list')
    if (bar) list.scrollLeft = lastScroll.bar
    else list.scrollTop = lastScroll.list
    return () => {
      if (bar) lastScroll.bar = list.scrollLeft
      else lastScroll.list = list.scrollTop
    }
  }, [bar])
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [])
  useEffect(() => {
    root.current
      .querySelector('[aria-current=true]')
      ?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  }, [active, order])
  function adjust(e) {
    const handle = e.currentTarget,
      box = root.current
    handle.setPointerCapture(e.pointerId)
    handle.onpointermove = (event) => {
      box.style.height =
        Math.max(
          80,
          Math.min(
            box.ownerDocument.defaultView.innerHeight - 180,
            box.getBoundingClientRect().bottom - event.clientY,
          ),
        ) + 'px'
    }
    handle.onlostpointercapture = () => {
      handle.onpointermove = null
      localStorage.setItem('agentsHeight', box.style.height)
    }
  }
  return (
    <section
      ref={root}
      className={bar ? 'agents-bar' : 'agents'}
      style={bar ? undefined : { height: localStorage.getItem('agentsHeight') || undefined }}
    >
      {!bar && (
        <>
          <div
            role="separator"
            aria-label="Agents"
            className="agent-divider"
            onPointerDown={adjust}
          />
          <div className="row">
            <strong className="grow">Agents</strong>
            <Tool label="AgentOffice" name="home" />
            <Tool
              label={sorts[order]}
              name={['sort', 'list', 'down', 'up'][order]}
              run={() => {
                const next = (order + 1) % 4
                localStorage.setItem('agentSort', String(next))
                setOrder(next)
              }}
            />
            <Tool label="New Agent…" name="plus" />
          </div>
        </>
      )}
      <div
        className="agent-list"
        onWheel={(e) => {
          if (bar) e.currentTarget.scrollLeft += e.deltaY
        }}
      >
        {[...ui.agents]
          .sort((a, b) => compare(a, b, order))
          .map(({ t, w, agent }) => (
            <button
              key={t.id}
              draggable
              onDragStart={(e) => {
                e.dataTransfer.setData('application/x-flowmux-tab', t.id)
                e.dataTransfer.effectAllowed = 'move'
              }}
              className="agent-entry"
              aria-current={t.id === active}
              title={agent.name + ' · ' + w.name + ' / ' + t.title}
              style={{ '--stripe': w.color }}
              onClick={() => ui.jump(t.id)}
            >
              <AgentLabel agent={agent} />
              <time>{elapsed(agent.since, now)}</time>
              <small>
                {w.name} · {t.title}
              </small>
            </button>
          ))}
      </div>
    </section>
  )
}
