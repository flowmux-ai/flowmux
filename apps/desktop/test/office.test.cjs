// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const test = require('node:test')
const { bubbles } = require('../office.cjs')

test('Speech prioritises focus over blocked over resting and never overlaps in tight rooms', () => {
  const items = ['idle', 'working', 'blocked'].map((state, id) => ({ state, id, x: 10, y: 45 }))
  assert.deepEqual([...bubbles(items, 175, 65, 2).keys()], [2])
  items[0].focus = true
  assert.deepEqual([...bubbles(items, 175, 65, 2).keys()], [0])
  assert.equal(bubbles(items, 70, 40, 0.2).size, 0)
  // Near the ceiling all three candidate positions clamp to the top.
  assert.equal(bubbles(items, 400, 300, 2).size, 1)
  const placed = [
    ...bubbles(
      items.map((item) => ({ ...item, y: 90 })),
      400,
      300,
      2,
    ).values(),
  ]
  assert.equal(placed.length, 2)
  assert.ok(Math.abs(placed[0].top - placed[1].top) >= 50)
})
