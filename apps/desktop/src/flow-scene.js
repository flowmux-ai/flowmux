// SPDX-License-Identifier: GPL-3.0-or-later
// GTK's Session Flow model (flowmux-core/session_flow.rs) for the renderer.
// A workspace supplies anchors, never edges.

export const sessionKey = (provider, id) => provider + ':' + id

export class Lineage {
  // Child -> parent. A fork has one source.
  parents = new Map()

  link(parent, child) {
    if (this.parents.has(child)) return this.parents.get(child) === parent
    for (let key = parent; key !== undefined; key = this.parents.get(key)) if (key === child) return false
    this.parents.set(child, parent)
    return true
  }

  nodes() {
    return [...new Set([...this.parents].flat())].sort()
  }

  // Ancestors, siblings and descendants of every anchor.
  project(anchors) {
    const adjacent = new Map()
    const near = (key) => adjacent.get(key) || adjacent.set(key, []).get(key)
    for (const [child, parent] of this.parents) {
      near(parent).push(child)
      near(child).push(parent)
    }
    const seen = new Set(anchors)
    for (const key of seen) for (const next of adjacent.get(key) || []) seen.add(next)
    const graph = new Lineage()
    for (const [child, parent] of this.parents) if (seen.has(child)) graph.parents.set(child, parent)
    return graph
  }

  families() {
    const children = new Map()
    for (const [child, parent] of this.parents) children.set(parent, [...(children.get(parent) || []), child])
    return [...children.keys()]
      .filter((key) => !this.parents.has(key))
      .sort()
      .map((root) => {
        const family = [root]
        for (const key of family) family.push(...(children.get(key) || []))
        return family
      })
  }
}

// One node per provider session, whichever sources mention it.
export function flowGraph({ native, saved, open, hosted = [], workspace }) {
  const all = new Lineage(),
    nodes = new Map()
  const add = (s, fields) => {
    const key = sessionKey(s.provider, s.sessionId)
    const node = nodes.get(key) || { key, provider: s.provider, sessionId: s.sessionId }
    nodes.set(key, Object.assign(node, fields, { title: node.title || s.title }))
    if (s.parentId) all.link(sessionKey(s.provider, s.parentId), key)
    return key
  }
  for (const s of native) add(s, { native: s.available, restore: !!s.restore })
  for (const s of saved) if (s.sessionId) add(s, { saved: s })
  for (const row of hosted) if (row.sessionId && !row.local) add(row, { detached: row })
  const anchors = new Set()
  // The active workspace's own tab wins when a session is open twice.
  for (const s of [...open].sort((a, b) => (a.workspace === workspace) - (b.workspace === workspace))) {
    const sessionId = s.sessionId || (s.chat && saved.find((c) => c.surface === s.surface)?.sessionId)
    if (!sessionId) continue
    const key = add({ ...s, sessionId }, { running: s.surface })
    if (s.workspace === workspace) anchors.add(key)
  }
  const lineage = all.project(anchors)
  return {
    lineage,
    anchors,
    nodes: lineage.nodes().map((key) => {
      const split = key.indexOf(':')
      const node = nodes.get(key) || { key, provider: key.slice(0, split), sessionId: key.slice(split + 1) }
      node.available = !!(node.running || node.detached || node.native || node.restore || node.saved)
      return node
    }),
  }
}

const finite = (p) => Number.isFinite(p?.x) && Number.isFinite(p?.y)
const clamp = (n, low, high) => Math.min(high, Math.max(low, n))
function bounds(points) {
  let box
  for (const p of points) {
    if (!finite(p)) continue
    box ??= { left: p.x, right: p.x, top: p.y, bottom: p.y }
    box.left = Math.min(box.left, p.x)
    box.right = Math.max(box.right, p.x)
    box.top = Math.min(box.top, p.y)
    box.bottom = Math.max(box.bottom, p.y)
  }
  return box
}

export const screen = (camera, p) => ({ x: p.x * camera.zoom + camera.x, y: p.y * camera.zoom + camera.y })

export function zoomAt(camera, cursor, factor) {
  if (!Number.isFinite(factor) || factor <= 0 || !finite(cursor)) return camera
  const zoom = clamp(camera.zoom * factor, 0.1, 4)
  return {
    zoom,
    x: cursor.x - ((cursor.x - camera.x) / camera.zoom) * zoom,
    y: cursor.y - ((cursor.y - camera.y) / camera.zoom) * zoom,
  }
}

export function fit(camera, points, width, height) {
  const box = bounds(points)
  if (!box || !(width > 0) || !(height > 0)) return camera
  const zoom = clamp(
    Math.min(
      Math.max(width - 100, 1) / (box.right - box.left + 100),
      Math.max(height - 60, 1) / (box.bottom - box.top + 60),
    ),
    0.1,
    2,
  )
  return {
    zoom,
    x: width / 2 - ((box.left + box.right) / 2) * zoom,
    y: height / 2 - ((box.top + box.bottom) / 2) * zoom,
  }
}

const GAP = 90
const CELL = 240
export class Layout {
  positions = new Map()
  velocity = new Map()
  centers = new Map()
  ticks = 0

  sync(lineage) {
    let offset = 0
    this.centers.clear()
    for (const family of lineage.families()) {
      const radius = 100 + Math.sqrt(family.length) * 32
      const box = bounds(family.map((key) => this.positions.get(key)))
      const center = box
        ? { x: (box.left + box.right) / 2, y: (box.top + box.bottom) / 2 }
        : { x: offset + radius, y: 0 }
      offset += radius * 2 + 120
      for (const key of family) {
        this.centers.set(key, { ...center })
        if (this.positions.has(key)) continue
        // A fixed seed: the same family starts with the same shape every time.
        let hash = 2166136261n
        for (const c of key) hash = BigInt.asUintN(64, (hash ^ BigInt(c.codePointAt(0))) * 16777619n)
        const angle = Number(hash % 62832n) / 10000
        const distance = radius * (0.3 + Number((hash >> 16n) % 700n) / 1000)
        this.positions.set(key, {
          x: center.x + Math.cos(angle) * distance,
          y: center.y + Math.sin(angle) * distance,
        })
      }
    }
    this.ticks = 0
  }

  // Centered rows of families. Each family keeps its shape.
  pack(lineage, aspect) {
    if (!(aspect > 0) || !Number.isFinite(aspect)) return false
    const families = lineage.families().flatMap((keys) => {
      const box = bounds(keys.map((key) => this.positions.get(key)))
      return box ? [{ keys, box, w: box.right - box.left, h: box.bottom - box.top }] : []
    })
    if (families.length < 2) return false
    const area = families.reduce((sum, f) => sum + (f.w + GAP) * (f.h + GAP), 0)
    const target = Math.max(Math.sqrt(area * aspect), ...families.map((f) => f.w))
    let y = 0,
      moved = false
    while (families.length) {
      let width = 0,
        count = 0
      while (count < families.length && (!count || width + families[count].w <= target)) width += families[count++].w + GAP
      const line = families.splice(0, count)
      const height = Math.max(...line.map((f) => f.h))
      let x = -(width - GAP) / 2
      for (const { keys, box, w, h } of line) {
        const dx = x - box.left,
          dy = y + (height - h) / 2 - box.top
        x += w + GAP
        if (Math.max(Math.abs(dx), Math.abs(dy)) < 0.5) continue
        for (const map of [this.positions, this.centers])
          for (const key of keys) {
            const p = map.get(key)
            if (p) map.set(key, { x: p.x + dx, y: p.y + dy })
          }
        moved = true
      }
      y += height + GAP
    }
    return moved
  }

  drag(key, point) {
    if (!finite(point) || !this.positions.has(key)) return
    this.positions.set(key, point)
    this.velocity.delete(key)
    this.ticks = 0
  }

  // Damped fixed steps with a hard budget. True while still moving.
  step(lineage, held) {
    if (this.ticks >= 300 || !lineage.parents.size) return false
    this.ticks++
    const keys = lineage.nodes().filter((key) => this.positions.has(key))
    const at = keys.map((key) => this.positions.get(key))
    const index = new Map(keys.map((key, i) => [key, i]))
    const grid = new Map()
    const cell = (p) => [Math.floor(p.x / CELL), Math.floor(p.y / CELL)]
    const forces = keys.map((key, i) => {
      const slot = cell(at[i]).join()
      if (!grid.has(slot)) grid.set(slot, [])
      grid.get(slot).push(i)
      const center = this.centers.get(key) || { x: 0, y: 0 }
      return { x: (center.x - at[i].x) * 0.0008, y: (center.y - at[i].y) * 0.0008 }
    })
    const push = (i, j, x, y) => {
      forces[i].x += x
      forces[i].y += y
      forces[j].x -= x
      forces[j].y -= y
    }
    for (const [i, p] of at.entries()) {
      const [cx, cy] = cell(p)
      for (let dx = -1; dx <= 1; dx++)
        for (let dy = -1; dy <= 1; dy++) {
          let near = 0
          for (const j of grid.get([cx + dx, cy + dy].join()) || []) {
            if (j <= i) continue
            if (++near > 64) break
            let x = p.x - at[j].x
            const y = p.y - at[j].y
            if (Math.abs(x) + Math.abs(y) < 0.01) x = 1
            const d2 = Math.max(x * x + y * y, 100)
            const scale = 650 / (d2 * Math.sqrt(d2))
            push(i, j, x * scale, y * scale)
          }
        }
    }
    for (const [child, parent] of lineage.parents) {
      const i = index.get(parent),
        j = index.get(child)
      if (i === undefined || j === undefined) continue
      const x = at[j].x - at[i].x,
        y = at[j].y - at[i].y
      const distance = Math.max(Math.hypot(x, y), 1)
      const scale = ((distance - 105) * 0.008) / distance
      push(i, j, x * scale, y * scale)
    }
    let speed = 0
    for (const [i, key] of keys.entries()) {
      if (key === held) continue
      const v = this.velocity.get(key) || { x: 0, y: 0 }
      v.x = clamp((v.x + forces[i].x) * 0.78, -12, 12)
      v.y = clamp((v.y + forces[i].y) * 0.78, -12, 12)
      this.velocity.set(key, v)
      this.positions.set(key, { x: at[i].x + v.x, y: at[i].y + v.y })
      speed = Math.max(speed, Math.abs(v.x) + Math.abs(v.y))
    }
    if (speed < 0.04 && this.ticks > 30) this.ticks = 300
    return this.ticks < 300
  }
}

export const LABEL = { w: 174, h: 20 }
const overlap = (a, b) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
// Nodes always stay visible; a title that would cover another one is dropped.
export function placeLabels(points, { width, height, zoom, selected, anchors }) {
  const rank = (key) => (key === selected ? 0 : anchors.has(key) ? 1 : 2)
  const visible = [...points]
    .filter(([, p]) => p.x >= 0 && p.y >= 0 && p.x <= width && p.y <= height)
    .sort((a, b) => rank(a[0]) - rank(b[0]))
  const stars = visible.map(([, p]) => ({ x: p.x - 10, y: p.y - 10, w: 20, h: 20 }))
  const labels = new Map()
  for (const [key, p] of visible) {
    if (points.size > 50 && zoom < 0.6 && rank(key) === 2) continue
    const x = clamp(p.x - LABEL.w / 2, 0, Math.max(width - LABEL.w, 0))
    for (const y of [p.y + 15, p.y - 15 - LABEL.h]) {
      const box = { x, y, ...LABEL }
      if (y < 0 || y + box.h > height) continue
      if ([...labels.values()].some((other) => overlap(box, other))) continue
      if (key !== selected && stars.some((star) => overlap(box, star))) continue
      labels.set(key, box)
      break
    }
  }
  return labels
}

export const STARS = 150
export const twinkles = (seed) => Array.from({ length: 8 }, (_, slot) => ((seed % STARS) + slot * 37) % STARS)
export function pulse(index, time) {
  const period = 4 + (index % 7) * 0.6
  return Math.sin((time * Math.PI * 2) / period + index * 2.399963) * 0.5 + 0.5
}
export const starAt = (index, width, height) => ({
  x: (((Math.imul(index, 2654435761) >>> 0) % 10000) / 10000) * width,
  y: (((Math.imul(index, 2246822519) >>> 0) % 10000) / 10000) * height,
})
