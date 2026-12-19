// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const instantiate = require('../office-engine/runtime.cjs')
const bytes = fs.readFileSync(path.resolve(__dirname, '../office-engine/office.wasm'))

// Trace the real Wasm simulation and surface lifetimes without a display.
// The separate Electron tests inspect the actual composited canvases.
function world(random, design = 0, n = 6) {
  const sprites = new Map()
  let next = 0,
    frame = 0,
    dimensions
  const positions = new Map()
  const target = 0
  const canvas = new Proxy(
    {
      allocate(w, h) {
        assert.ok(w > 0 && h > 0)
        sprites.set(++next, [w, h])
        return next
      },
      release(id) {
        assert.ok(sprites.delete(id), 'double release')
      },
      upload(id, ptr) {
        const [w, h] = sprites.get(id)
        assert.ok(ptr + 4 * w * h <= engine.memory.buffer.byteLength)
      },
      blit(id, src, x, y, alpha) {
        assert.ok(id === target || sprites.has(id))
        assert.ok(sprites.has(src))
        assert.ok(Number.isFinite(x + y) && alpha >= 0 && alpha <= 1)
      },
    },
    { get: (obj, key) => obj[key] || (() => {}) },
  )
  const engine = instantiate(
    bytes,
    {
      random,
      dimensions(k, w, h) {
        dimensions = { w, h }
      },
      position(k, id, x, y, flags) {
        assert.ok(x >= 0 && x <= dimensions.w && y >= 0 && y <= dimensions.h)
        positions.set(id, { x, y, flags })
      },
    },
    canvas,
  )
  engine.create(1, design, n)
  return {
    positions,
    sync(statuses) {
      statuses.forEach((status, i) => engine.member(1, i, (design * 6 + i) % 120, status, 0))
      engine.sync_room(1)
    },
    tick(ticks, animate = true) {
      for (let i = 0; i < ticks; i++) engine.advance(1, 0.1, animate)
      positions.clear()
      return engine.render(1, target, 1.25, frame++, 19, 35)
    },
    close() {
      assert.ok(sprites.size > 0)
      engine.drop_room(1)
      assert.equal(sprites.size, 0, 'all cached sprites and the room must be released')
    },
  }
}

test('All 48 native designs accept six occupants in a single office', () => {
  for (let i = 0; i < 48; i++) {
    const w = world(() => 0.5, i)
    w.sync([0, 1, 2, 3, 4, 0])
    w.tick(1)
    assert.equal(w.positions.size, 6)
    w.close()
  }
})
for (const [name, seed, expected] of [
  ['stand-up', 0.4, 1],
  ['delivery', 0.7, 2],
]) {
  test('Rest cycle, ' + name + ' and return use the shared GTK simulation', () => {
    const w = world(() => seed)
    w.sync(Array(6).fill(3))
    const phases = new Set()
    let moved = false,
      visited = false,
      finished = false
    for (let sec = 0; sec < 265; sec++) {
      const phase = w.tick(10)
      phases.add(phase)
      if (phase === 0 && phases.has(expected)) finished = true
      for (const { flags } of w.positions.values()) {
        if (flags & 1) moved = true
        if (flags & 2) visited = true
      }
    }
    assert.ok(moved && visited && finished)
    assert.ok(phases.has(expected))
    if (expected === 2) assert.ok(phases.has(3), 'courier must set down pizza')
    w.close()
  })
}
test('Busy offices suppress events and reduced motion cancels travel and visits', () => {
  const w = world(() => 0.4)
  w.sync([0, 0, 0, 0, 3, 3])
  for (let i = 0; i < 200; i++) assert.equal(w.tick(10), 0)
  w.sync([3, 3, 3, 3, 3, 3, 1])
  w.tick(1)
  assert.ok(w.positions.get(6).flags & 8)
  w.tick(1, false)
  assert.equal(w.positions.get(6).flags, 0)
  w.sync([0, 3, 3, 3, 3, 3])
  w.tick(1)
  assert.ok(w.positions.get(6).flags & 4)
  w.tick(50, false)
  assert.equal(w.positions.size, 6)
  w.close()
})
