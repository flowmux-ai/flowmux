// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const instantiate = require('../office-engine/runtime.cjs')
const { bubbles } = require('../office.cjs')
const bytes = fs.readFileSync(path.resolve(__dirname, '../office-engine/office.wasm'))

// Trace the real Wasm simulation and surface lifetimes without a display.
// The separate Electron tests inspect the actual composited canvases.
function world(random, design = 0, n = 6) {
  const boxes = new Map()
  const names = new Map()
  let count = 1
  let revisions = 0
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
      describe(key, ptr, len) {
        names.set(key, new TextDecoder().decode(new Uint8Array(engine.memory.buffer, ptr, len)))
      },
      invalidate_layout() {
        revisions++
      },
      visible_key: (index) => index + 1,
      place(key, left, top, w, h, scale) {
        if (key === 1) dimensions = { w, h }
        boxes.set(key, { left, top, width: w * scale + 2, height: h * scale + 30, scale })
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
    names,
    get revisions() {
      return revisions
    },
    designs: engine.designs(),
    daylight: engine.daylight,
    arrange(rooms, width, height) {
      while (count < rooms) {
        count++
        engine.create(count, count - 1, (count % 8) + 1)
      }
      boxes.clear()
      engine.arrange(rooms, width, height)
      return [...boxes.values()]
    },
    sync(statuses) {
      statuses.forEach((status, i) => engine.member(1, i, (design * 6 + i) % 120, status, 0))
      engine.sync_room(1)
    },
    tick(ticks, animate = true) {
      for (let i = 0; i < ticks; i++) engine.advance(1, 0.1, animate)
      engine.arrange(1, 1280, 690)
      positions.clear()
      return engine.render(1, target, 1.25, frame++, 19, 35)
    },
    close() {
      assert.ok(sprites.size > 0)
      for (let i = 1; i <= count; i++) engine.drop_room(i)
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
test('Six active teammates can show their tasks together in each 540px office', () => {
  for (let i = 0; i < 48; i++) {
    const w = world(() => 0.5, i)
    w.sync(Array(6).fill(0))
    w.tick(1)
    const [box] = w.arrange(1, 542, 500)
    const members = Array.from(w.positions, ([id, pos]) => ({ id, ...pos, state: 'working', detail: 'Running tests' }))
    const placed = bubbles(members, box.width - 2, box.height - 30, box.scale, members)
    assert.equal(placed.size, 6, 'design ' + i)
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

test('One live room grows beyond four seats and shrinks after departures, not status updates', () => {
  const w = world(() => 0.5, 0, 1)
  const scale = () => w.arrange(1, 800, 480)[0].scale
  w.sync([0])
  const small = scale()
  w.sync([1])
  assert.equal(w.revisions, 1)
  w.sync(Array(12).fill(0))
  w.tick(1, false)
  assert.equal(w.positions.size, 12)
  assert.equal(w.revisions, 2)
  assert.ok(scale() < small)
  w.sync([0])
  assert.equal(w.revisions, 2)
  w.tick(50, false)
  assert.equal(w.positions.size, 1)
  assert.ok(w.revisions > 2)
  assert.equal(scale(), small)
  w.close()
})

test('Different size rooms share one scale and leave space for neighbouring titles', () => {
  const worldMap = world(() => 0.5)
  assert.equal(worldMap.designs, 48)
  for (const n of [1, 4, 9, 16, 48]) {
    for (const [w, h] of [
      [1280, 690],
      [540, 480],
      [3840, 2100],
    ]) {
      const boxes = worldMap.arrange(n, w, h)
      assert.equal(boxes.length, n)
      for (const [i, b] of boxes.entries()) {
        assert.ok(
          b.left >= 0 && b.top >= 0 && b.left + b.width <= w + 1 && b.top + b.height <= h + 1,
        )
        assert.ok(b.scale > 0)
        assert.equal(b.scale, boxes[0].scale)
        assert.ok(Math.abs(((b.width - 2) * 9) / 16 - (b.height - 30)) < 1e-6)
        for (const a of boxes.slice(i + 1))
          assert.ok(
            b.left + b.width + 3 <= a.left ||
              a.left + a.width + 3 <= b.left ||
              b.top + b.height + 3 <= a.top ||
              a.top + a.height + 3 <= b.top,
          )
      }
    }
  }
  assert.equal(new Set(worldMap.names.values()).size, worldMap.designs)
  worldMap.tick(1)
  worldMap.close()
})

test('Local window lighting follows GTK daylight boundaries', () => {
  const w = world(() => 0.5)
  assert.deepEqual(
    [0, 4, 5, 6, 7, 16, 17, 18, 19, 23].map(w.daylight),
    [3, 3, 0, 0, 1, 1, 2, 2, 3, 3],
  )
  w.tick(1)
  w.close()
})
