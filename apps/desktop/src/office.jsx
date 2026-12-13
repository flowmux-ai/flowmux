// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import plans from '../office/rooms.json'
import { arrange, daylight, hands, bubbles } from '../office.cjs'
import { Tool } from './icons'
import { Emblem } from './agents'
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
function art(id) {
  return 'url("' + new URL('dist/office/' + id + '.png', window.location.href).href + '")'
}

function Clock({ hour, minute, style }) {
  const canvas = useRef()
  useLayoutEffect(() => {
    const ctx = canvas.current.getContext('2d')
    ctx.clearRect(0, 0, 14, 14)
    hands(hour, minute).forEach((points, i) => {
      ctx.fillStyle = i ? '#d9484f' : '#2a2233'
      for (const [x, y] of points) ctx.fillRect(x, y, 1, 1)
    })
  }, [hour, minute])
  return (
    <canvas
      className="office-clock"
      ref={canvas}
      width="14"
      height="14"
      style={style}
      aria-hidden="true"
    />
  )
}

function Teammate({ member, plan, ui, bubble }) {
  const { agent, t, state, pose } = member
  const [left, top, x, y, frames] = pose
  const [cols, rows, w, h] = plan.sheet
  const pos = (i) =>
    pct(frames[i] % cols, cols - 1) + ' ' + pct(Math.floor(frames[i] / cols), rows - 1)
  const [speech, description] = labels[state]
  const text = agent.name + ' · ' + t.title + ' · ' + description
  return (
    <>
      {frames && (
        <div
          className="office-pose"
          aria-hidden="true"
          data-static={frames.every((i) => i === frames[0])}
          style={{
            left: pct(left, plan.width),
            top: pct(top, plan.height),
            width: pct(w, plan.width),
            height: pct(h, plan.height),
            backgroundSize: cols * 100 + '% ' + rows * 100 + '%',
            '--first': pos(0),
            '--second': pos(1),
            '--third': pos(2),
            '--fourth': pos(3),
          }}
        />
      )}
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
          left: pct(x - 16, plan.width),
          top: pct(y - 74, plan.height),
          width: pct(32, plan.width),
          height: pct(76, plan.height),
        }}
      >
        <span className="office-name">
          <Emblem name={agent.name} />
          <span>{agent.name}</span>
        </span>
      </button>
      {bubble && (
        <span className="office-bubble" aria-hidden="true" data-status={state} style={bubble}>
          {speech}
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

function Room({ room, box, select, ui, now, engine, measure }) {
  const [hover, setHover] = useState(null)
  const [focus, setFocus] = useState(null)
  const roster = room.members.map((m, i) => {
    const state = states.includes(m.agent.status) ? m.agent.status : 'unknown'
    const code = states.indexOf(state)
    return { ...m, state, code, pose: room.plan.sprites[i * states.length + code] }
  })
  const { host, frame } = useScene(engine, { ...room, members: roster }, box, measure)
  const plan = frame ? { ...room.plan, width: frame.width, height: frame.height } : room.plan
  const members = engine ? frame?.members || [] : roster
  const talking = useSpeech(members, ui.suspended)
  const candidates = []
  for (const m of members) {
    const id = m.t.id
    const active = id === focus || id === hover
    if (active || talking(m))
      candidates.push({ id, state: m.state, x: m.pose[2], y: m.pose[3], focus: active })
  }
  const scale = box ? (box.width - 2) / plan.width : 0
  const speech = box && bubbles(candidates, box.width - 2, box.height - 30, scale)
  const hour = now.getHours(),
    minute = now.getMinutes()
  const light = daylight(hour)
  return (
    <section className="office-cell" hidden={!box} style={box}>
      <button
        className="office-sign"
        onClick={select}
        title={
          room.w.name + ' · ' + room.count + ' teammates\n' + plan.name + '\nSelect to enlarge'
        }
      >
        {room.w.name} · {room.count}
      </button>
      <div
        className="office-room"
        data-event={frame?.event}
        data-time={frame?.clock.join('-')}
        ref={host}
        data-light={light}
        onMouseOver={(e) => setHover(e.target.closest('.teammate')?.dataset.id)}
        onMouseLeave={() => setHover(null)}
        onFocus={(e) => setFocus(e.target.dataset.id)}
        onBlur={() => setFocus(null)}
        style={{
          '--atlas': engine ? undefined : art(plan.design),
          '--label-scale': Math.min(1, Math.max(0.8, scale)),
          backgroundImage: engine ? undefined : art(plan.design + '-' + plan.lights[light]),
        }}
      >
        {!engine &&
          plan.clocks.map(([x, y], i) => (
            <Clock
              key={i}
              hour={hour}
              minute={minute}
              style={{
                left: pct(x, plan.width),
                top: pct(y, plan.height),
                width: pct(28, plan.width),
                height: pct(28, plan.height),
              }}
            />
          ))}
        {box &&
          members.map((m) => (
            <Teammate key={m.t.id} member={m} plan={plan} bubble={speech.get(m.t.id)} ui={ui} />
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
  const engine = useEngine(ui.suspended, now)
  const [dimensions, resize] = useState({})
  function measure(id, width, height) {
    resize((old) =>
      old[id]?.width === width && old[id]?.height === height
        ? old
        : { ...old, [id]: { width, height } },
    )
  }
  const groups = new Map()
  for (const member of ui.agents) {
    if (!groups.has(member.w.id)) groups.set(member.w.id, [])
    groups.get(member.w.id).push(member)
  }
  const detail = groups.size > 1 && groups.has(selected)
  useEffect(() => {
    if (!detail && selected) select(null)
  }, [detail, selected])
  const rooms = []
  for (const [id, members] of groups) {
    if (!engine && detail && id !== selected) continue
    const plan = plans[Number(BigInt('0x' + id.replaceAll('-', '')) % BigInt(plans.length))]
    // The baked fallback has four seats. The live plan grows with the team.
    const seats = engine ? members.length : 4
    for (let i = 0; i < members.length; i += seats)
      rooms.push({
        key: id + i,
        plan,
        w: members[i].w,
        count: members.length,
        members: members.slice(i, i + seats),
      })
  }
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
  const visible = detail ? rooms.filter((r) => r.w.id === selected) : rooms
  const layout = visible.map((r) => r.key).join(',')
  const boxes = useMemo(() => {
    const rects = arrange(
      visible.map((r) => (engine && dimensions[r.key]) || r.plan),
      ...size,
    )
    return new Map(visible.map((r, i) => [r.key, rects[i]]))
  }, [size, layout, dimensions, engine])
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
        {engine === undefined
          ? null
          : rooms.length
            ? rooms.map((room) => (
                <Room
                  key={room.key}
                  room={room}
                  engine={engine}
                  measure={measure}
                  box={boxes.get(room.key)}
                  ui={ui}
                  now={now}
                  select={() => select(detail ? null : room.w.id)}
                />
              ))
            : 'Start an agent in a workspace to open an office.'}
      </div>
      <div className="office-caption">
        Select an office name to enlarge · Select a teammate to visit their terminal ·{' '}
        {plans.length} office designs
      </div>
    </>
  )
}
