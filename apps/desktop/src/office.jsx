// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { activity, bubbles } from '../office.cjs'
import { thread } from './surfaces'
import { Emblem, Tool } from './icons'
import { useEngine, useScene } from './office-engine'
import './office.css'

const states = ['working', 'blocked', 'done', 'idle', 'unknown']
const labels = {
  working: ['Working…', 'Working · at the desk'],
  blocked: ['Need your input', 'Needs you · waiting for input'],
  done: ['Task complete!', 'Done · taking a break'],
  idle: ['Taking a break', 'Idle · resting'],
  unknown: ['Checking in…', 'Unknown · checking in'],
  ended: ['Session ended', 'Session ended'],
}
const pct = (n, d) => (100 * n) / d + '%'
function Teammate({ member, plan, ui, bubble, detail }) {
  const { agent, t, state, x, y } = member
  const [speech, description] = labels[state]
  const status = agent.retry === 'reconnecting' ? 'Reconnecting…' : agent.retry ? 'Retrying…' : speech
  const text = [agent.name, t.title, agent.retry ? status : description, detail].filter(Boolean).join(' · ')
  return (
    <>
      <button
        className="teammate"
        data-motion={member.flags}
        disabled={state === 'ended'}
        title={text}
        aria-label={text}
        data-status={state}
        data-id={t.id}
        onClick={() => ui.focusAgent(t.id)}
        style={{
          left: pct(x - 8, plan.width),
          top: pct(y - 37, plan.height),
          width: pct(16, plan.width),
          height: pct(38, plan.height),
        }}
      >
        <span className="office-name">
          <Emblem name={agent.name} />
          <span>{agent.name}</span>
        </span>
      </button>
      {bubble && (
        <span className="office-bubble" aria-hidden="true" data-status={state} style={bubble}>
          {detail ? <>
            <strong>{agent.name} · {status}</strong>
            <span dir="auto">{detail}</span>
          </> : status}
        </span>
      )}
    </>
  )
}

// Resting teammates talk briefly on arrival and on a change of status.
// Calculate the next expiry rather than polling every office on a frame timer.
function useSpeech(members, paused) {
  const ages = useRef(new Map())
  const [tick, refresh] = useState(0)
  const key = members.map((m) => m.t.id + ':' + m.state).join(',')
  useLayoutEffect(() => {
    if (paused) return
    const now = performance.now()
    let wait = Infinity
    const next = new Map()
    for (const { t, state } of members) {
      const old = ages.current.get(t.id)
      const end = old?.state === state ? old.end : now + (state === 'done' ? 6000 : 4000)
      next.set(t.id, { state, end })
      if (end > now && state !== 'working' && state !== 'blocked') wait = Math.min(wait, end - now)
    }
    ages.current = next
    if (wait < Infinity) {
      const timer = setTimeout(() => refresh((n) => n + 1), Math.ceil(wait))
      return () => clearTimeout(timer)
    }
  }, [key, tick, paused])
  const now = performance.now()
  return ({ t, state }) => {
    const record = ages.current.get(t.id)
    return (
      state === 'working' ||
      state === 'blocked' ||
      state === 'ended' ||
      record?.state !== state ||
      record.end > now
    )
  }
}

function Room({ room, select, ui, engine }) {
  const [hover, setHover] = useState(null)
  const [focus, setFocus] = useState(null)
  const roster = room.members.map((m) => {
    const state = states.includes(m.agent.status) ? m.agent.status : 'unknown'
    const code = states.indexOf(state)
    return { ...m, state, code }
  })
  const { host, frame, layout: plan } = useScene(engine, { ...room, members: roster })
  const box = plan?.box
  const members = frame?.members || []
  const talking = useSpeech(members, ui.suspended)
  const candidates = []
  for (const m of members) {
    const id = m.t.id
    const active = id === focus || id === hover
    if (active || talking(m)) candidates.push({
      id, state: m.state, x: m.x, y: m.y, focus: active, detail: room.details.get(id),
    })
  }
  const scale = box ? (box.width - 2) / plan.width : 0
  const speech = box && bubbles(candidates, box.width - 2, box.height - 30, scale, members)
  return (
    <section className="office-cell" hidden={!box} style={box}>
      <button
        className="office-sign"
        onClick={select}
        title={
          room.w.name +
          ' · ' +
          room.count +
          ' teammates\n' +
          (plan?.name ?? '') +
          '\nSelect to enlarge'
        }
      >
        {room.w.name} · {room.count}
      </button>
      <div
        className="office-room"
        data-event={frame?.event}
        data-time={frame?.clock.join('-')}
        ref={host}
        data-light={frame?.light}
        onMouseOver={(e) => setHover(e.target.closest('.teammate')?.dataset.id)}
        onMouseLeave={() => setHover(null)}
        onFocus={(e) => setFocus(e.target.dataset.id)}
        onBlur={() => setFocus(null)}
        style={{ '--label-scale': Math.min(1, Math.max(0.8, scale / 2)) }}
      >
        {box &&
          members.map((m) => (
            <Teammate key={m.t.id} member={m} plan={plan} bubble={speech.get(m.t.id)}
              detail={room.details.get(m.t.id)} ui={ui} />
          ))}
      </div>
    </section>
  )
}

export function Office({ ui, close }) {
  const [selected, select] = useState(null)
  const [size, setSize] = useState([0, 0])
  const [now, setNow] = useState(() => new Date())
  const map = useRef()
  const [attempt, retry] = useState(0)
  const engine = useEngine(ui.suspended, now, attempt)
  // A streaming reply or plan update need not change the agent's status.
  const [, refresh] = useState(0)
  useEffect(() => {
    if (ui.suspended) return
    let timer
    const update = (event) => {
      if (thread(event.detail)?.status !== 'working') return
      timer ??= setTimeout(() => {
        timer = undefined
        refresh(n => n + 1)
      }, 250)
    }
    window.addEventListener('view-update', update)
    return () => {
      clearTimeout(timer)
      window.removeEventListener('view-update', update)
    }
  }, [ui.suspended])
  const groups = new Map()
  for (const member of ui.agents) {
    if (!groups.has(member.w.id)) groups.set(member.w.id, [])
    groups.get(member.w.id).push(member)
  }
  const detail = groups.size > 1 && groups.has(selected)
  useEffect(() => {
    if (!detail && selected) select(null)
  }, [detail, selected])
  const rooms = Array.from(groups, ([key, members]) => ({
    key,
    w: members[0].w,
    count: members.length,
    members,
    details: new Map(members.map(({ t, agent }) => [t.id, activity(agent, thread(t.id))])),
  }))
  const count = (...states) => ui.agents.filter((x) => states.includes(x.agent.status)).length
  useLayoutEffect(() => {
    const el = map.current
    const fit = () => setSize([el.clientWidth, el.clientHeight])
    const observer = new el.ownerDocument.defaultView.ResizeObserver(fit)
    observer.observe(el)
    fit()
    return () => observer.disconnect()
  }, [])
  useEffect(() => {
    if (ui.suspended) return
    let timer
    function update() {
      const date = new Date()
      setNow(date)
      timer = setTimeout(update, 60000 - date.getSeconds() * 1000 - date.getMilliseconds())
    }
    update()
    return () => clearTimeout(timer)
  }, [ui.suspended])
  const visible = detail ? selected : rooms.map((r) => r.key).join(',')
  useLayoutEffect(() => {
    if (!engine) return
    const keys = visible ? visible.split(',').map((id) => engine.keys.get(id)) : []
    engine.worker.postMessage({
      type: 'layout',
      keys,
      width: size[0],
      height: size[1],
      density: window.devicePixelRatio,
    })
  }, [size, visible, engine])
  return (
    <>
      <div className="office-header">
        <Tool label="Back to workspace" name="back" run={close} />
        <div>
          <strong>AgentOffice</strong>
          <small>Your agents, under one roof</small>
        </div>
        {detail && (
          <button title="Fit every workspace into this window" onClick={() => select(null)}>
            All offices
          </button>
        )}
      </div>
      <div className="office-caption">
        {groups.size} offices · {ui.agents.length} teammates · {count('working')} working ·{' '}
        {count('blocked')} need you · {count('idle', 'done')} resting
      </div>
      <div ref={map} className="office-map" aria-label="AgentOffice map" data-paused={ui.suspended}>
        {engine === null ? (
          <div className="office-error" role="alert">
            <p>Could not render AgentOffice. Select an agent to open its tab or retry.</p>
            <button aria-label="Retry AgentOffice" onClick={() => retry(attempt + 1)}>
              Retry AgentOffice
            </button>
            {ui.agents.map(({ agent, t, w }) => (
              <button key={t.id} onClick={() => ui.focusAgent(t.id)}>
                {w.name} · {agent.name} · {t.title}
              </button>
            ))}
          </div>
        ) : (
          engine &&
          (rooms.length
            ? rooms.map((room) => (
                <Room
                  key={room.key}
                  room={room}
                  engine={engine}
                  ui={ui}
                  select={() => select(detail ? null : room.w.id)}
                />
              ))
            : 'Start an agent in a workspace to open an office.')
        )}
      </div>
      <div className="office-caption">
        {engine &&
          'Select an office name to enlarge · Select a teammate to visit their terminal · ' +
            engine.designs +
            ' office designs'}
      </div>
    </>
  )
}
