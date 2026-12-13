// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const {
  PAGE,
  railIndices,
  turnsOf,
  excerpt,
  firstLine,
  failed,
  clampWidth,
} = require('../chat-navigation.cjs')

test('rail preserves endpoints, current and keyboard focus within 30 markers', () => {
  assert.equal(PAGE, 24)
  for (const count of [0, 1, 24, 30, 31, 60, 80, 200]) {
    for (const active of [-1, 0, 1, 2, 29, 87, count - 2, count - 1, count]) {
      const focused = active + 1
      const marks = railIndices(count, active, focused)
      assert.equal(marks.length, Math.min(count, 30))
      assert.deepEqual(
        marks,
        [...new Set(marks)].sort((a, b) => a - b),
      )
      assert.ok(marks.every((i) => i >= 0 && i < count))
      for (const n of [0, active, focused, count - 1])
        if (n >= 0 && n < count) assert.ok(marks.includes(n))
    }
  }
})
test('steers and work stay with the prompt, and orphan answers have no marker', () => {
  const rows = [
    { body: 'tail' },
    { own: true, body: 'prompt' },
    { body: 'work' },
    { own: true, steered: true, body: 'more' },
    { error: true },
    { own: true, body: 'next' },
  ]
  const turns = turnsOf(rows, 'working', { questions: [{}] })
  assert.deepEqual(
    turns.map((t) => [t.start, t.end, t.status]),
    [
      [1, 5, 'Failed'],
      [5, 6, 'Waiting for answer'],
    ],
  )
  assert.ok(failed(turns[0]))
  assert.equal(turns[1].pending, true)
  assert.equal(turnsOf(rows, 'working', {}).at(-1).status, 'Waiting for approval')
  assert.equal(turnsOf(rows, 'working').at(-1).status, 'Working')
  assert.equal(turnsOf(rows, 'done').at(-1).status, 'Completed')
  assert.deepEqual(turnsOf(rows.slice(0, 1), 'working'), [])
})
test('outline and preview respect prompt boundaries and Unicode', () => {
  const [image, prompt] = turnsOf([
    { own: true, body: ' ', files: [{}] },
    { own: true, body: '  첫 질문\r\n 다음   줄' },
    { body: 'reply' },
  ])
  assert.equal(firstLine(image), 'Image')
  assert.equal(firstLine(prompt), '첫 질문')
  assert.equal(excerpt(prompt, 300), '첫 질문 다음 줄')
  const many = { question: { body: '😀'.repeat(400) } }
  assert.equal(firstLine(many), '😀'.repeat(160))
  assert.equal(excerpt(many, 300), '😀'.repeat(300))
})
test('composer matches measured GTK AdwClamp widths before margins', () => {
  for (const [width, expected] of [
    [300, 300],
    [400, 400],
    [512, 507],
    [600, 582],
    [650, 622],
    [750, 695],
    [800, 728],
    [900, 790],
    [960, 823],
    [990, 839],
    [998, 843],
    [1000, 844],
    [1020, 854],
    [1100, 891],
    [1200, 932],
    [1300, 967],
    [1500, 1021],
    [1600, 1041],
    [1800, 1069],
    [1900, 1078],
    [2000, 1084],
    [2400, 1092],
  ])
    assert.equal(clampWidth(width), expected, String(width))
})
