// SPDX-License-Identifier: GPL-3.0-or-later
// Session Flow's sky, physics and pointer input, ported from the GTK canvas.
// React owns the nodes and titles; this module only moves them.
import { fit, placeLabels, pulse, screen, starAt, STARS, twinkles, zoomAt } from './flow-scene'

const rgba = (c, a) => 'rgba(' + c.map((v) => Math.round(v * 255)).join() + ',' + a + ')'
function gradient(ctx, circles, stops) {
  const fill = ctx.createRadialGradient(...circles)
  for (const [at, color] of stops) fill.addColorStop(at, color)
  ctx.fillStyle = fill
}
function disc(ctx, x, y, radius) {
  ctx.beginPath()
  ctx.arc(x, y, radius, 0, Math.PI * 2)
  ctx.fill()
}

// A node is a star: glow, two rays and a bright core.
function starImage(document, color, radius, luminous) {
  const size = Math.ceil(radius * 2.6) * 2
  const canvas = document.createElement('canvas')
  canvas.width = canvas.height = size * 3
  const ctx = canvas.getContext('2d')
  ctx.scale(3, 3)
  ctx.translate(size / 2, size / 2)
  gradient(ctx, [0, 0, radius * 0.4, 0, 0, radius * 2.6], [
    [0, rgba(color, luminous ? 0.48 : 0.15)],
    [0.45, rgba(color, luminous ? 0.15 : 0.05)],
    [1, rgba(color, 0)],
  ])
  disc(ctx, 0, 0, radius * 2.6)
  if (luminous) {
    const ray = ctx.createLinearGradient(-radius * 1.8, 0, radius * 1.8, 0)
    ray.addColorStop(0, rgba(color, 0))
    ray.addColorStop(0.5, rgba(color, 0.6))
    ray.addColorStop(1, rgba(color, 0))
    ctx.save()
    ctx.fillStyle = ray
    for (let i = 0; i < 2; i++) {
      ctx.fillRect(-radius * 1.8, -0.5, radius * 3.6, 1)
      ctx.rotate(Math.PI / 2)
    }
    ctx.restore()
  }
  const white = luminous ? 0.82 : 0.25
  gradient(ctx, [-radius * 0.2, -radius * 0.25, 0, 0, 0, radius], [
    [0, rgba(color.map((v) => v + (1 - v) * white), 1)],
    [0.42, rgba(color, 1)],
    [0.85, rgba(color.map((v) => v * 0.65), 0.9)],
    [1, rgba(color, 0)],
  ])
  disc(ctx, 0, 0, radius)
  if (!luminous) {
    ctx.strokeStyle = rgba([0.82, 0.84, 0.9], 1)
    ctx.lineWidth = 1.5
    ctx.beginPath()
    ctx.moveTo(-5, 5)
    ctx.lineTo(5, -5)
    ctx.stroke()
  }
  return 'url(' + canvas.toDataURL() + ')'
}

function paintSky(ctx, width, height) {
  ctx.fillStyle = rgba([0.025, 0.035, 0.08], 1)
  ctx.fillRect(0, 0, width, height)
  for (let i = 0; i < STARS; i++) {
    const { x, y } = starAt(i, width, height)
    if (i % 7 === 0) {
      gradient(ctx, [x, y, 0, x, y, 3.5], [
        [0, rgba([0.7, 0.82, 1], 0.28)],
        [1, rgba([0.45, 0.65, 1], 0)],
      ])
      disc(ctx, x, y, 3.5)
    }
    ctx.fillStyle = rgba([0.74, 0.84, 1], 0.28 + (i % 4) * 0.1)
    disc(ctx, x, y, i % 7 === 0 ? 1.2 : 0.65)
  }
}

export function mountScene(el, { layout, view, on }) {
  const document = el.ownerDocument
  const win = document.defaultView
  const still = win.matchMedia('(prefers-reduced-motion: reduce)')
  const sky = el.querySelector('canvas')
  const background = document.createElement('canvas')
  const stars = twinkles(Math.floor(Math.random() * 2 ** 32))
  let camera = { x: view.x, y: view.y, zoom: view.zoom }
  let { initialized, selected } = view
  let graph, nodes, lines
  let width = 0,
    height = 0
  let arrange = false,
    settle = false
  let frame, last, drag, twinkle
  let space = false,
    zoomed = 0,
    time = 0

  for (const [name, ...star] of [
    ['open', [0.43, 0.86, 0.94], 8, true],
    ['saved', [0.65, 0.57, 0.95], 6, true],
    ['missing', [0.4, 0.43, 0.53], 6, false],
  ])
    el.style.setProperty('--star-' + name, starImage(document, ...star))

  function drawSky() {
    if (!width || !height) return
    const ratio = win.devicePixelRatio || 1
    const w = Math.round(width * ratio),
      h = Math.round(height * ratio)
    if (background.width !== w || background.height !== h) {
      for (const canvas of [sky, background]) {
        canvas.width = w
        canvas.height = h
        canvas.getContext('2d').scale(ratio, ratio)
      }
      paintSky(background.getContext('2d'), width, height)
    }
    const ctx = sky.getContext('2d')
    ctx.drawImage(background, 0, 0, width, height)
    for (const star of stars) {
      const { x, y } = starAt(star, width, height)
      const light = pulse(star, time)
      const radius = 3 + 3 * light
      const core = rgba([0.8, 0.89, 1], 0.4 + 0.55 * light)
      gradient(ctx, [x, y, 0, x, y, radius], [
        [0, core],
        [0.28, core],
        [0.55, rgba([0.52, 0.7, 1], 0.12)],
        [1, rgba([0.52, 0.7, 1], 0)],
      ])
      disc(ctx, x, y, radius)
    }
  }
  // Only while this window is in use, and never against a drag or a zoom.
  function updateSky() {
    clearInterval(twinkle)
    twinkle = undefined
    if (still.matches || document.hidden || !document.hasFocus()) return
    twinkle = setInterval(() => {
      if (drag || win.performance.now() - zoomed < 200) return
      time += 0.05
      drawSky()
    }, 50)
  }

  const points = () => new Map(graph.nodes.map(({ key }) => [key, screen(camera, layout.positions.get(key))]))
  function fitAll() {
    camera = fit(camera, graph.nodes.map(({ key }) => layout.positions.get(key)), width, height)
    initialized = true
  }
  function draw() {
    if (!graph?.nodes.length || !width || !height) return
    if ((arrange && layout.pack(graph.lineage, width / height)) || !initialized) {
      fitAll()
      settle = true
    }
    arrange = false
    const at = points()
    const labels = placeLabels(at, { width, height, zoom: camera.zoom, selected, anchors: graph.anchors })
    for (const [key, node] of nodes) {
      const { x, y } = at.get(key)
      node.style.left = x + 'px'
      node.style.top = y + 'px'
      node.toggleAttribute('data-selected', key === selected)
      const title = node.firstElementChild
      const box = labels.get(key)
      title.style.visibility = box ? '' : 'hidden'
      if (box) title.style.transform = 'translate(' + (box.x - x) + 'px,' + (box.y - y) + 'px)'
    }
    for (const line of lines) {
      const p = at.get(line.dataset.parent),
        c = at.get(line.dataset.child)
      const length = Math.hypot(c.x - p.x, c.y - p.y)
      const [stroke, arrow] = line.children
      stroke.setAttribute('x2', length)
      arrow.setAttribute('transform', 'translate(' + (length - 14) + ')')
      line.setAttribute(
        'transform',
        'translate(' + p.x + ' ' + p.y + ') rotate(' + (Math.atan2(c.y - p.y, c.x - p.x) * 180) / Math.PI + ')',
      )
    }
  }
  function save() {
    if (!graph) return
    on.save(
      { ...camera, initialized, selected },
      Object.fromEntries(graph.nodes.map(({ key }) => [key, layout.positions.get(key)])),
    )
  }
  function animate() {
    if (frame) return
    if (still.matches || !graph?.nodes.length) {
      el.dataset.settled = ''
      return
    }
    delete el.dataset.settled
    last = 0
    frame = win.requestAnimationFrame(function tick(now) {
      frame = win.requestAnimationFrame(tick)
      // GTK steps once per 60 Hz frame. Other frame rates keep that speed.
      if (now - last < 15) return
      const steps = last ? Math.min(60, Math.round((now - last) * 0.06)) : 1
      last = now
      let active = true
      for (let i = 0; i < steps && active; i++) active = layout.step(graph.lineage, drag?.key)
      if (settle) {
        fitAll()
        settle = active
      }
      draw()
      if (active) return
      win.cancelAnimationFrame(frame)
      frame = undefined
      el.dataset.settled = ''
      save()
    })
  }

  const local = (e) => {
    const box = el.getBoundingClientRect()
    return { x: e.clientX - box.x, y: e.clientY - box.y }
  }
  function hit(cursor) {
    let best,
      reach = 18
    for (const [key, p] of points()) {
      const distance = Math.hypot(p.x - cursor.x, p.y - cursor.y)
      if (distance <= reach) [best, reach] = [key, distance]
    }
    return best
  }
  const events = {
    wheel(e) {
      e.preventDefault()
      if (!e.deltaY || !graph) return
      settle = false
      zoomed = win.performance.now()
      // A pinch arrives as Ctrl+wheel carrying -100·ln(scale). One wheel notch is 120.
      const pinch = e.ctrlKey && Math.abs(e.deltaY) < 50
      const notches = e.wheelDeltaY ? -e.wheelDeltaY / 120 : e.deltaY / 100
      camera = zoomAt(camera, local(e), Math.exp(pinch ? -e.deltaY / 100 : -notches * 0.15))
      draw()
      save()
    },
    pointerdown(e) {
      if (e.button > 1 || !graph) return
      if (e.button === 1) e.preventDefault()
      settle = false
      const start = local(e)
      const key = e.button === 0 && !space ? hit(start) : undefined
      drag = { key, start, origin: key ? layout.positions.get(key) : camera, moved: false }
      el.setPointerCapture(e.pointerId)
    },
    pointermove(e) {
      if (!drag) return
      const now = local(e)
      const x = now.x - drag.start.x,
        y = now.y - drag.start.y
      if (!drag.moved && Math.hypot(x, y) < 5) return
      drag.moved = true
      const { key, origin } = drag
      if (key) {
        layout.drag(key, { x: origin.x + x / camera.zoom, y: origin.y + y / camera.zoom })
        animate()
      } else camera = { ...camera, x: origin.x + x, y: origin.y + y }
      draw()
    },
    pointerup() {
      const done = drag
      drag = undefined
      if (!done) return
      save()
      if (done.key && !done.moved) on.activate(done.key)
    },
    pointercancel() {
      drag = undefined
    },
    focusout(e) {
      if (el.contains(e.relatedTarget)) return
      drag = undefined
      space = false
    },
    focusin(e) {
      const key = e.target.dataset.key
      if (key && e.target.matches(':focus-visible')) select(key)
    },
    keydown(e) {
      if (e.key === ' ') {
        e.preventDefault()
        space = true
      } else if (e.key === 'Enter' && e.target === el && selected) on.activate(selected)
      else if (e.key.startsWith('Arrow') && graph?.nodes.length) {
        e.preventDefault()
        const keys = graph.nodes.map((n) => n.key)
        const index = keys.indexOf(selected)
        const step = ['ArrowLeft', 'ArrowUp'].includes(e.key) ? -1 : 1
        const next = keys[index < 0 ? 0 : (index + step + keys.length) % keys.length]
        nodes.get(next).focus({ preventScroll: true })
        select(next)
      }
    },
    keyup(e) {
      if (e.key === ' ') space = false
    },
  }
  function select(key) {
    if (selected !== key) {
      selected = key
      draw()
      save()
    }
    on.select(key)
  }

  const observer = new win.ResizeObserver(resize)
  function resize() {
    width = el.clientWidth
    height = el.clientHeight
    drawSky()
    draw()
  }
  for (const [name, run] of Object.entries(events)) el.addEventListener(name, run, { passive: false })
  const watched = [
    [win, 'focus'],
    [win, 'blur'],
    [document, 'visibilitychange'],
    [still, 'change'],
  ]
  for (const [target, name] of watched) target.addEventListener(name, updateSky)
  observer.observe(el)
  // A fast history response can finish before the first resize notification.
  resize()
  updateSky()

  return {
    show(next) {
      const edges = (g) => JSON.stringify([...(g?.lineage.parents || [])].sort())
      const changed = edges(graph) !== edges(next)
      const several = (g) => g.lineage.families().length > 1
      if (changed && next.nodes.length) {
        layout.sync(next.lineage)
        arrange = true
        if (graph?.nodes.length && (several(graph) || several(next))) initialized = false
      }
      if (drag?.key && !next.nodes.some((n) => n.key === drag.key)) drag = undefined
      graph = next
      nodes = new Map([...el.querySelectorAll('[data-key]')].map((node) => [node.dataset.key, node]))
      lines = [...el.querySelectorAll('svg g')]
      draw()
      if (changed) animate()
      else if (!frame) el.dataset.settled = ''
    },
    choose(key) {
      selected = key
      draw()
      save()
    },
    fit() {
      if (!graph?.nodes.length || !width || !height) return
      settle = false
      layout.pack(graph.lineage, width / height)
      fitAll()
      draw()
      save()
    },
    dispose() {
      win.cancelAnimationFrame(frame)
      clearInterval(twinkle)
      observer.disconnect()
      for (const [name, run] of Object.entries(events)) el.removeEventListener(name, run)
      for (const [target, name] of watched) target.removeEventListener(name, updateSky)
    },
  }
}
