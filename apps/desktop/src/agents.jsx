// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState, useEffect, useRef, useLayoutEffect } from 'react'
import { Emblem, Icon, Tool } from './icons'
import { attention, elapsed, nextAgentTick, surfaceTitle } from '../sidebar-details.cjs'
const lastScroll = { bar: 0, list: 0 }
// On macOS, repainting text every second keeps a large Metal allocation alive.
// Move a prepainted column until the clock switches to minutes.
const seconds = Array.from({ length: 60 }, (_, i) => i + 's').join('\n')
function agentTime(since, now) {
  const label = elapsed(since, now)
  if (window.flowmux.platform !== 'darwin' || !label.endsWith('s')) return <time>{label}</time>
  return (
    <time data-seconds={seconds} style={{ '--elapsed': label.slice(0, -1) }}>
      {label}
    </time>
  )
}
const modes = ['attention', 'workspace', 'recently_finished', 'oldest_finished']
const sorts = [
  'Sort: input, failures, results, then activity',
  'Sort: workspace order',
  'Sort: recently finished first',
  'Sort: longest finished first',
]
// GTK's agent_notification_target: where an unread agent result blinks.
export function highlights(options, place) {
  const target = ['workspace', 'both'].includes(options?.agent_notification_target)
    ? options.agent_notification_target
    : 'agent_bar'
  return target === 'both' || target === place
}
const statusText = {
  blocked: '응답 대기',
  done: '응답 완료',
  working: '작업 중',
  reconnecting: '재연결 중',
  retrying: '재시도 중',
  idle: '유휴',
  unknown: '상태 미확인',
  running: '실행 중',
  failed: '응답 실패',
}
export const stateText = ({ retry, status, outcome }) =>
  statusText[retry || (status === 'done' && outcome === 'failed' ? outcome : status)]
export function agentSummary(agent) {
  const status = stateText(agent)
  return !agent.retry && agent.detail ? status + ' · ' + agent.detail : status
}
export const hostedAgent = ({ provider: name, state: status, outcome, detail }) =>
  ({ name, status, outcome, detail })
export function presence(old, event) {
  const { presence: id, name } = event
  const { outcome } = event
  const ended = event.status === 'done' && ['canceled', 'unknown'].includes(outcome)
  const status = ended ? 'idle' : event.process && event.status === 'unknown' ? 'running' : event.status
  const last = old[id]
  const { sessionId, parentId, forkable } = event
  const detail = event.detail || event.progress
  if (!name && !last) return old
  const agent = last?.name === name && last.sessionId === sessionId
  const same = agent && last.status === (status || 'unknown')
  if (
    same &&
    last.parentId === parentId &&
    last.forkable === forkable &&
    last.outcome === outcome &&
    last.detail === detail
  )
    return old
  // An approval does not restart the turn it belongs to.
  const busy = (x) => ['working', 'blocked'].includes(x)
  const next = { ...old }
  if (name)
    next[id] = {
      name,
      status: status || 'unknown',
      since: same || (agent && busy(last.status) && busy(status)) ? last.since : Date.now(),
      detail,
      outcome,
      sessionId,
      parentId,
      forkable,
    }
  else delete next[id]
  return next
}
function compare(a, b, order) {
  const left = a.agent,
    right = b.agent
  if (order === 1) return 0
  if (order === 0) return attention(left) - attention(right) || left.since - right.since
  const finished = (x) => ['idle', 'done'].includes(x.status)
  if (finished(left) && finished(right)) return (order === 2 ? -1 : 1) * (left.since - right.since)
  return Number(finished(right)) - Number(finished(left))
}
function State({ agent }) {
  return (
    <span className="agent-state" title={agentSummary(agent)} data-state={agent.retry || agent.status}>
      {['working', 'running'].includes(agent.status) ? (
        <span className="agent-spinner" aria-hidden="true" />
      ) : (
        <Icon name="pause" />
      )}
    </span>
  )
}
export function AgentLabel({ agent, overflow = 0 }) {
  return (
    <span className="agent-label" title={agent.name + ' · ' + agentSummary(agent)}>
      <State agent={agent} />
      <Emblem name={agent.name} />
      {agent.name}
      {overflow > 0 && ' +' + overflow + (overflow === 1 ? ' agent' : ' agents')}
    </span>
  )
}
export function Agents({ ui, bar = false }) {
  const order = modes.includes(ui.options.agent_sort_mode)
    ? modes.indexOf(ui.options.agent_sort_mode)
    : Number(localStorage.getItem('agentSort')) || 0
  const [revision, tick] = useState(0)
  const now = Date.now()
  const next = nextAgentTick(ui.agents, now)
  const root = useRef()
  const active = ui.p?.content.active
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
    if (!Number.isFinite(next)) return
    const timer = setTimeout(() => tick((n) => n + 1), Math.max(1, next - Date.now()))
    return () => clearTimeout(timer)
  }, [next, revision])
  useEffect(() => {
    root.current
      .querySelector('[aria-current=true]')
      ?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  }, [active, order])
  function height(grip, next) {
    const box = root.current
    const max = Math.max(
      90,
      Math.floor(
        Math.min(
          box.parentElement.clientHeight * 0.65,
          box.ownerDocument.defaultView.innerHeight - 180,
        ),
      ),
    )
    if (next != null) {
      box.style.height = Math.round(Math.max(90, Math.min(max, next))) + 'px'
    }
    grip.setAttribute('aria-valuemax', max)
    grip.setAttribute('aria-valuenow', box.offsetHeight)
  }
  useLayoutEffect(() => {
    if (bar) return
    const box = root.current
    const grip = box.querySelector('.agent-divider')
    const observer = new box.ownerDocument.defaultView.ResizeObserver(() => height(grip))
    observer.observe(box)
    observer.observe(box.parentElement)
    height(grip)
    return () => observer.disconnect()
  }, [bar])
  function resizeKey(e) {
    const values = {
      ArrowUp: root.current.offsetHeight + 12,
      ArrowDown: root.current.offsetHeight - 12,
      Home: 90,
      End: Infinity,
    }
    if (!Object.hasOwn(values, e.key)) return
    e.preventDefault()
    height(e.currentTarget, values[e.key])
    localStorage.setItem('agentsHeight', root.current.style.height)
  }
  async function control(request) {
    try {
      const result = await window.flowmux.service(request)
      if (result) ui.toast(result)
    } catch (error) {
      ui.toast(error.message)
    }
  }
  function adjust(e) {
    const handle = e.currentTarget
    handle.setPointerCapture(e.pointerId)
    handle.onpointermove = (event) =>
      height(handle, root.current.getBoundingClientRect().bottom - event.clientY)
    handle.onlostpointercapture = () => {
      handle.onpointermove = null
      localStorage.setItem('agentsHeight', root.current.style.height)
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
            aria-label="Resize Agents"
            tabIndex={0}
            aria-orientation="horizontal"
            aria-valuemin={90}
            onFocus={(e) => height(e.currentTarget)}
            onKeyDown={resizeKey}
            className="agent-divider"
            onPointerDown={adjust}
          />
          <div className="row">
            <strong className="grow">Agents</strong>
            <Tool label="AgentOffice" name="home" run={() => ui.show('AgentOffice')} />
            <Tool
              label={sorts[order]}
              name={['alert', 'list', 'down', 'up'][order]}
              run={() => {
                const next = (order + 1) % 4
                localStorage.setItem('agentSort', String(next))
                window.flowmux.service({
                  op: 'options',
                  options: { agent_sort_mode: modes[next] },
                })
              }}
            />
            {window.flowmux.platform !== 'win32' && (
              <Tool label="Check other Agent Hosts" name="list" run={() => control({ op: 'otherHosts' })} />
            )}
            <Tool label="New Agent…" name="plus" run={ui.newAgent} />
          </div>
        </>
      )}
      <div
        className="agent-list"
        onWheel={(e) => {
          if (bar) e.currentTarget.scrollLeft += e.deltaY
        }}
      >
        {ui.managed.map((row) => (
          <div className="row managed-agent" key={row.instance}>
          <button
            className="agent-entry grow"
            disabled={!row.ready}
            title={[row.label, row.cwd, row.instance].join('\n')}
            aria-current={row.local === active}
            onClick={() => ui.openHosted(row)}
            draggable={row.ready}
            onDragStart={(e) => {
              e.dataTransfer.setData(
                row.local ? 'application/x-flowmux-tab' : 'application/x-flowmux-agent',
                row.local || row.key,
              )
              e.dataTransfer.effectAllowed = 'move'
            }}
          >
            <State agent={hostedAgent(row)} />
            <span className="grow">
              <span className="agent-label">
                <Emblem name={row.provider} />
                <strong>
                  {row.provider} · {row.label}
                </strong>
              </span>
              <span className="agent-desc" title={row.detail}>
                {[row.state !== 'running' && stateText(hostedAgent(row)), row.detail, row.status]
                  .filter(Boolean)
                  .join(' · ')}
              </span>
            </span>
          </button>
          <Tool name="x" label={row.force ? 'Force terminate agent' : 'Terminate agent'}
            run={row.stopping && !row.force ? null : () => control({ op: 'stopHosted', key: row.key, force: row.force })} />
          </div>
        ))}
        {[...ui.agents]
          .sort((a, b) => compare(a, b, order))
          .map(({ t, w, agent, tokens }) => (
            <button
              key={t.id}
              draggable={!w.background}
              onDragStart={(e) => {
                e.dataTransfer.setData('application/x-flowmux-tab', t.id)
                e.dataTransfer.effectAllowed = 'move'
              }}
              className={
                'agent-entry' +
                (highlights(ui.options, 'agent_bar') && ui.notices.some((n) => n.id === t.id)
                  ? ' attention'
                  : '')
              }
              aria-current={t.id === active}
              title={agent.name + ' · ' + w.name + ' / ' + t.title}
              style={{ '--stripe': w.color }}
              onClick={() => ui.jump(t.id)}
            >
              <State agent={agent} />
              <span className="grow">
                <span className="agent-label">
                  <Emblem name={agent.name} />
                  <strong>{agent.name}</strong>
                  {tokens > 0 && <small>{tokens.toLocaleString()} tokens</small>}
                  {agentTime(agent.since, now)}
                </span>
                <span className="agent-desc" title={agent.detail || undefined}>
                  {stateText(agent)} · {(!agent.retry && agent.detail) || surfaceTitle(t) || w.name}{w.background && ' · Background'}
                </span>
              </span>
            </button>
          ))}
      </div>
    </section>
  )
}
