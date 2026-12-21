// SPDX-License-Identifier: GPL-3.0-or-later
import { useEffect, useLayoutEffect, useRef, useState } from 'react'

// Share one cache across visible rooms. Its lifetime is the AgentOffice view.
export function useEngine(paused, now, attempt) {
  const [engine, setEngine] = useState()
  const [motion, setMotion] = useState(true)
  useLayoutEffect(() => {
    const media = window.matchMedia('(prefers-reduced-motion: reduce)')
    const changed = () => setMotion(!media.matches)
    changed()
    let worker
    let closed = false
    const fail = (error) => {
      if (closed) return
      closed = true
      console.error('Office renderer unavailable', error.message)
      worker?.terminate()
      setEngine(null)
    }
    try {
      worker = new Worker(new URL('dist/office-worker.js', window.location.href), {
        name: 'AgentOffice',
      })
      const handlers = new Map()
      worker.onmessage = ({ data }) => {
        if (closed) return
        if (data.designs)
          setEngine({
            worker,
            handlers,
            designs: data.designs,
            keys: new Map(),
            next: 0,
            fail,
            media,
          })
        else handlers.get(data.key)?.(data)
      }
      worker.onerror = fail
    } catch (error) {
      fail(error)
    }
    media.addEventListener('change', changed)
    return () => {
      closed = true
      media.removeEventListener('change', changed)
      worker?.terminate()
    }
  }, [attempt])
  useEffect(() => {
    engine?.worker.postMessage({
      type: 'time',
      animate: motion,
      paused,
      clock: [now.getHours(), now.getMinutes()],
    })
  }, [engine, paused, motion, now])
  return engine
}
const variant = (id, count) => Number(BigInt('0x' + id.replaceAll('-', '')) % BigInt(count))
export function useScene(engine, room) {
  const host = useRef()
  const session = useRef()
  const [frame, update] = useState()
  const [layout, place] = useState()
  const roster = JSON.stringify(
    room.members.map(({ t, state, agent }) => [t.id, t.title, agent.name, state, agent.reading, agent.retry]),
  )
  useLayoutEffect(() => {
    const { worker, handlers } = engine
    const key = ++engine.next
    const canvas = host.current.ownerDocument.createElement('canvas')
    canvas.setAttribute('aria-hidden', 'true')
    canvas.className = 'office-canvas'
    host.current.appendChild(canvas)
    const records = new Map()
    const keys = new Map()
    const state = { key, keys, records, next: 0, revision: 0 }
    session.current = state
    engine.keys.set(room.key, key)
    handlers.set(key, (data) => {
      if ('box' in data) {
        place(data)
        return
      }
      // A queued frame can still describe the previous roster or status.
      if (data.revision !== state.revision) return
      const members = []
      for (const [index, x, y, flags] of data.positions) {
        const entry = records.get(index)
        if (!entry) continue
        members.push({ ...entry, flags, x, y })
      }
      for (const [index, entry] of records) {
        if (entry.state === 'ended' && !members.some((m) => m.t.id === entry.t.id)) {
          records.delete(index)
          keys.delete(entry.t.id)
        }
      }
      update({ members, event: data.event, clock: data.clock, light: data.light })
    })
    try {
      const target = canvas.transferControlToOffscreen()
      worker.postMessage(
        {
          type: 'create',
          key,
          design: variant(room.key, engine.designs),
          count: room.count,
          canvas: target,
        },
        [target],
      )
    } catch (e) {
      engine.fail(e)
    }
    return () => {
      engine.keys.delete(room.key)
      handlers.delete(key)
      worker.postMessage({ type: 'drop', key })
      canvas.remove()
      session.current = null
    }
  }, [engine, room.key])
  useLayoutEffect(() => {
    const s = session.current
    const next = new Set(room.members.map((m) => m.t.id))
    for (const [index, member] of s.records) {
      if (!next.has(member.t.id)) s.records.set(index, { ...member, state: 'ended' })
    }
    const actors = room.members
      .slice()
      .sort((a, b) => a.t.id.localeCompare(b.t.id))
      .map((member) => {
        const id = member.t.id
        if (!s.keys.has(id)) s.keys.set(id, ++s.next)
        const index = s.keys.get(id)
        s.records.set(index, member)
        return [index, variant(id, 120), member.code, !!member.agent.reading]
      })
    engine.worker.postMessage({
      type: 'members',
      key: s.key,
      actors,
      revision: ++s.revision,
      // Chromium can deliver the media change event after a presence update.
      animate: !engine.media.matches,
    })
  }, [engine, roster])
  return { host, frame, layout }
}
