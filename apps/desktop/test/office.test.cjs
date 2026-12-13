// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const test = require('node:test')
const fs = require('node:fs')
const path = require('node:path')
const { arrange, daylight, hands, bubbles } = require('../office.cjs')
const plans = require('../office/rooms.json')

test('Every room has complete, bounded art for each light and seat', () => {
  const images = new Set()
  const png = (name, width, height) => {
    const bytes = fs.readFileSync(path.join(__dirname, '../office', name + '.png'))
    assert.equal(bytes.readUInt32BE(16), width)
    assert.equal(bytes.readUInt32BE(20), height)
    images.add(name + '.png')
  }
  assert.equal(plans.length, 48)
  for (const [i, p] of plans.entries()) {
    assert.equal(p.design, i)
    assert.equal(p.lights.length, 4)
    for (const light of new Set(p.lights)) png(i + '-' + light, p.width, p.height)
    assert.equal(p.clocks.length, 1)
    assert.equal(p.sprites.length, 20)
    const [cols, rows, w, h] = p.sheet
    png(i, cols * w, rows * h)
    for (const [left, top, x, y, frames] of p.sprites) {
      assert.ok(left >= 0 && top >= 0 && left + w <= p.width && top + h <= p.height)
      assert.ok(x >= left && x <= left + w && y >= top && y <= top + h)
      assert.equal(frames.length, 4)
      assert.ok(frames.every((f) => Number.isInteger(f) && f >= 0 && f < cols * rows))
    }
  }
  assert.deepEqual(
    fs
      .readdirSync(path.join(__dirname, '../office'))
      .filter((x) => x.endsWith('.png'))
      .sort(),
    Array.from(images).sort(),
  )
})

test('Local window lighting and clock hands use GTK boundaries and art pixels', () => {
  assert.deepEqual(
    [0, 4, 5, 6, 7, 16, 17, 18, 19, 23].map(daylight),
    [3, 3, 0, 0, 1, 1, 2, 2, 3, 3],
  )
  assert.deepEqual(hands(0, 0), [
    [
      [7, 7],
      [7, 6],
      [7, 5],
    ],
    [
      [7, 7],
      [7, 6],
      [7, 5],
      [7, 4],
      [7, 3],
    ],
  ])
  assert.deepEqual(hands(6, 30)[1].at(-1), [7, 11])
  assert.deepEqual(hands(15, 0), hands(3, 0))
})

test('Different size rooms share one scale and leave space for neighbouring titles', () => {
  for (const n of [1, 4, 9, 16, 48]) {
    for (const [w, h] of [
      [1280, 690],
      [540, 480],
      [3840, 2100],
    ]) {
      const boxes = arrange(plans.slice(0, n), w, h)
      assert.equal(boxes.length, n)
      for (const [i, b] of boxes.entries()) {
        assert.ok(
          b.left >= 0 && b.top >= 0 && b.left + b.width <= w + 1 && b.top + b.height <= h + 1,
        )
        assert.ok(
          Math.abs((b.width - 2) / plans[i].width - (boxes[0].width - 2) / plans[0].width) < 1e-5,
        )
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
})

test('Speech prioritises focus over blocked over resting and never overlaps in tight rooms', () => {
  const items = ['idle', 'working', 'blocked'].map((state, id) => ({ state, id, x: 20, y: 90 }))
  assert.deepEqual([...bubbles(items, 175, 65, 1).keys()], [2])
  items[0].focus = true
  assert.deepEqual([...bubbles(items, 175, 65, 1).keys()], [0])
  assert.equal(bubbles(items, 70, 40, 0.1).size, 0)
  // Near the ceiling all three candidate positions clamp to the top.
  assert.equal(bubbles(items, 400, 300, 1).size, 1)
  const placed = [
    ...bubbles(
      items.map((item) => ({ ...item, y: 180 })),
      400,
      300,
      1,
    ).values(),
  ]
  assert.equal(placed.length, 2)
  assert.ok(Math.abs(placed[0].top - placed[1].top) >= 50)
})
