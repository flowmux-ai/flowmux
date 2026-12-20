// SPDX-License-Identifier: GPL-3.0-or-later
const instantiate = require('./runtime.cjs')
const surfaces = new Map()
const rooms = new Map()
let next = 0
const ctx = (id) => surfaces.get(id).ctx
const rgba = (r, g, b, a) => 'rgba(' + [r * 255, g * 255, b * 255, a].join(',') + ')'
function attach(canvas, output = false) {
  const context = canvas.getContext('2d', { willReadFrequently: !output })
  context.imageSmoothingEnabled = false
  surfaces.set(++next, { ctx: context, density: 1 })
  return next
}
const canvas = {
  allocate(w, h) {
    if (w * h > 8388608 || w > 16384 || h > 16384) return 0
    return attach(new OffscreenCanvas(w, h))
  },
  release(id) {
    const { canvas } = ctx(id)
    canvas.width = canvas.height = 0
    surfaces.delete(id)
  },
  upload(id, ptr) {
    const c = ctx(id)
    const { width, height } = c.canvas
    const bytes = new Uint8ClampedArray(engine.memory.buffer, ptr, width * height * 4)
    for (let i = 0; i < bytes.length; i += 4) {
      const b = bytes[i]
      bytes[i] = bytes[i + 2]
      bytes[i + 2] = b
    }
    c.putImageData(new ImageData(bytes, width, height), 0, 0)
  },
  density(id, s) {
    surfaces.get(id).density = s
    ctx(id).setTransform(s, 0, 0, s, 0, 0)
  },
  save: (id) => ctx(id).save(),
  restore: (id) => ctx(id).restore(),
  scale: (id, x, y) => ctx(id).scale(x, y),
  translate: (id, x, y) => ctx(id).translate(x, y),
  blit(id, src, x, y, alpha, smooth) {
    const c = ctx(id)
    const {
      ctx: { canvas },
      density,
    } = surfaces.get(src)
    c.imageSmoothingEnabled = !!smooth
    c.globalAlpha = alpha
    c.drawImage(canvas, x, y, canvas.width / density, canvas.height / density)
    c.globalAlpha = 1
  },
  color(id, r, g, b, a) {
    ctx(id).fillStyle = rgba(r, g, b, a)
  },
  rectangle: (id, x, y, w, h) => ctx(id).rect(x, y, w, h),
  arc: (id, x, y, r, start, end) => ctx(id).arc(x, y, r, start, end),
  fill(id) {
    const c = ctx(id)
    c.fill()
    c.beginPath()
  },
  tile(id, src, x, y) {
    const c = ctx(id)
    const {
      ctx: { canvas },
      density,
    } = surfaces.get(src)
    const brush = c.createPattern(canvas, 'repeat')
    brush.setTransform(new DOMMatrix().translate(x, y).scale(1 / density))
    c.fillStyle = brush
  },
  glow(id, x, y, r) {
    ctx(id).fillStyle = ctx(id).createRadialGradient(x, y, 0, x, y, r)
  },
  stop(id, t, r, g, b, a) {
    ctx(id).fillStyle.addColorStop(t, rgba(r, g, b, a))
  },
}
let layoutDirty = false
let viewport = { keys: [], width: 0, height: 0, density: 1 }
const engine = instantiate(
  require('./office.wasm'),
  {
    random: Math.random,
    describe(key, ptr, len) {
      const bytes = new Uint8Array(engine.memory.buffer, ptr, len)
      rooms.get(key).name = new TextDecoder().decode(bytes)
    },
    invalidate_layout() {
      layoutDirty = true
    },
    visible_key: (index) => viewport.keys[index],
    place(key, left, top, w, h, scale) {
      const room = rooms.get(key)
      room.width = w
      room.height = h
      room.scale = Math.min(2, scale * viewport.density)
      room.resize = true
      const box = scale ? { left, top, width: w * scale + 2, height: h * scale + 30 } : null
      postMessage({ key, box, name: room.name, width: w, height: h })
    },
    position(key, id, x, y, flags) {
      const r = rooms.get(key)
      r.positions.push([id, x, y, flags])
    },
  },
  canvas,
)

postMessage({ designs: engine.designs() })

let animate = true,
  paused = false,
  clock = [0, 0],
  timer,
  last
function tick() {
  clearTimeout(timer)
  if (paused || !rooms.size) return
  const now = performance.now()
  const elapsed = last == null ? 0 : Math.min(0.1, (now - last) / 1000)
  last = now
  const frame = animate ? Math.floor(now / 160) : 0
  let settling = false
  for (const [key, r] of rooms) {
    r.changed = engine.advance(key, elapsed, animate)
    if (!animate && engine.departing(key)) settling = true
  }
  if (layoutDirty) {
    layoutDirty = false
    const { keys, width, height } = viewport
    engine.arrange(keys.length, width, height)
  }
  for (const [key, r] of rooms) {
    if (!r.scale) continue
    if (!r.changed && frame === r.frame && r.clock === clock && !r.resize) continue
    r.frame = frame
    r.clock = clock
    const { scale } = r
    const c = ctx(r.target)
    const width = Math.ceil(r.width * scale)
    const height = Math.ceil(r.height * scale)
    if (scale !== r.density || c.canvas.width !== width || c.canvas.height !== height) {
      r.density = scale
      c.canvas.width = width
      c.canvas.height = height
      canvas.density(r.target, scale)
    }
    r.resize = false
    r.positions = []
    const event = engine.render(key, r.target, scale, frame, ...clock)
    if (event < 0) continue
    // The canvas presents frames directly. Only changed hit targets and
    // participant state need a message to the desktop.
    const info = JSON.stringify([r.positions, event, clock])
    if (info !== r.info) {
      r.info = info
      postMessage({
        key,
        positions: r.positions,
        event,
        clock,
        light: engine.daylight(clock[0]),
        revision: r.revision,
      })
    }
  }
  if (animate || settling) timer = setTimeout(tick, Math.max(1, 34 - (performance.now() - now)))
}
self.onmessage = ({ data: m }) => {
  const { key } = m
  if (m.type === 'time') {
    animate = m.animate
    paused = m.paused
    clock = m.clock
    last = null
  } else if (m.type === 'create') {
    rooms.set(key, { target: attach(m.canvas, true) })
    engine.create(key, m.design, m.count)
    return
  } else if (m.type === 'members') {
    animate = m.animate
    rooms.get(key).revision = m.revision
    rooms.get(key).info = null
    for (const a of m.actors) engine.member(key, ...a)
    engine.sync_room(key)
  } else if (m.type === 'layout') {
    viewport = m
    layoutDirty = true
    const visible = new Set(m.keys)
    for (const [id, room] of rooms) {
      if (visible.has(id) || !room.scale) continue
      engine.hide_room(id)
      const c = ctx(room.target).canvas
      c.width = c.height = 1
      room.scale = room.info = null
      postMessage({ key: id, box: null })
    }
  } else if (m.type === 'drop') {
    engine.drop_room(key)
    canvas.release(rooms.get(key).target)
    rooms.delete(key)
    viewport.keys = viewport.keys.filter((id) => id !== key)
    if (!rooms.size) clearTimeout(timer)
    return
  }
  clearTimeout(timer)
  timer = setTimeout(tick, 0)
}
