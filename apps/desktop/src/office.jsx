// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useLayoutEffect, useRef, useState } from 'react'
import plans from '../office/rooms.json'
import { Tool } from './icons'
import { statusText } from './agents'
import './office.css'

const states = ['working', 'blocked', 'done', 'idle', 'unknown']
const pct = (n, d) => (100 * n) / d + '%'
function Teammate({ member, slot, plan, ui }) {
  const { agent, t } = member
  const state = states.includes(agent.status) ? agent.status : 'unknown'
  const [x, y, sx, sy, w, h] = plan.sprites[slot * states.length + states.indexOf(state)]
  const pos = (n) => pct(sx + w * n, plan.width - w)
  const text = agent.name + ' · ' + statusText[state]
  return (
    <button
      className="teammate"
      title={text + ' · ' + t.title}
      aria-label={text}
      data-status={state}
      onClick={() => ui.focusAgent(t.id)}
      style={{
        width: pct(w, plan.width),
        height: pct(h, plan.height),
        left: pct(x, plan.width),
        top: pct(y, plan.height),
        backgroundSize: pct(plan.width, w) + ' ' + pct(plan.total, h),
        backgroundPositionY: pct(sy, plan.total - h),
        '--first': pos(0),
        '--second': pos(1),
        '--third': pos(2),
        '--fourth': pos(3),
      }}
    >
      <span>{agent.name}</span>
    </button>
  )
}
function Room({ room, select, ui }) {
  // The native default is the workspace UUID modulo the design count.
  const id = BigInt('0x' + room.w.id.replaceAll('-', ''))
  const plan = plans[Number(id % BigInt(plans.length))]
  return (
    <section className="office-cell">
      <button className="office-sign" onClick={select} title={plan.name}>
        {room.w.name} · {room.members.length}
      </button>
      <div
        className="office-room"
        style={{
          '--atlas':
            'url("' +
            new URL('dist/office/' + plan.design + '.png', window.location.href).href +
            '")',
          backgroundSize: '100% ' + pct(plan.total, plan.height),
        }}
      >
        {room.members.map((member, i) => (
          <Teammate key={member.t.id} slot={i} plan={plan} member={member} ui={ui} />
        ))}
      </div>
    </section>
  )
}
export function Office({ ui, close }) {
  const [selected, select] = useState(null)
  const map = useRef()
  const groups = new Map()
  for (const member of ui.agents) {
    if (!groups.has(member.w.id)) groups.set(member.w.id, [])
    groups.get(member.w.id).push(member)
  }
  const detail = groups.has(selected)
  const rooms = []
  for (const [id, members] of groups) {
    if (detail && id !== selected) continue
    // Keep additional seats reachable without decoding oversized room images.
    for (let i = 0; i < members.length; i += 4)
      rooms.push({ key: id + i, w: members[i].w, members: members.slice(i, i + 4) })
  }
  const count = (...states) => ui.agents.filter((x) => states.includes(x.agent.status)).length
  useLayoutEffect(() => {
    const el = map.current
    const fit = () => {
      const w = el.clientWidth,
        h = el.clientHeight
      let cols = 1,
        max = 0
      for (let n = 1; n <= rooms.length; n++) {
        const size = Math.min(w / n, (h / Math.ceil(rooms.length / n) - 34) * 1.65)
        if (size > max) {
          max = size
          cols = n
        }
      }
      el.style.setProperty('--cols', cols)
      el.style.setProperty('--rows', Math.max(1, Math.ceil(rooms.length / cols)))
    }
    const observer = new el.ownerDocument.defaultView.ResizeObserver(fit)
    observer.observe(el)
    fit()
    return () => observer.disconnect()
  }, [rooms.length])
  return (
    <>
      <div className="office-header">
        <Tool label="Back to workspace" name="back" run={close} />
        <div>
          <strong>AgentOffice</strong>
          <small>Your agents, under one roof</small>
        </div>
        {detail && <button onClick={() => select(null)}>All offices</button>}
      </div>
      <div className="office-caption">
        {groups.size} offices · {ui.agents.length} teammates · {count('working')} working ·{' '}
        {count('blocked')} need you · {count('idle', 'done')} resting
      </div>
      <div ref={map} className="office-map" aria-label="AgentOffice map" data-paused={ui.suspended}>
        {rooms.length
          ? rooms.map((room) => (
              <Room
                key={room.key}
                room={room}
                ui={ui}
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
