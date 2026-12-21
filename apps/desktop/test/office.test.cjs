// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const test = require('node:test')
const { activity, bubbles } = require('../office.cjs')
const { codexWork, claudeWork } = require('../work.cjs')

test('Office follows current work without exposing prompts, edits or tool output', () => {
  const agent = { status: 'working' }
  const work = []
  const chat = {
    status: 'working',
    messages: [
      { body: 'old reply', work: [{ title: 'old task', running: true }] },
      { own: true, body: 'private', work },
    ],
  }
  assert.equal(activity(agent, chat), undefined)
  work.push(codexWork({ id: 'a', type: 'fileChange', changes: [{ path: 'src/ui.js', diff: '+private' }] }, true))
  assert.equal(activity(agent, chat), 'File changes · src/ui.js')
  work[0].running = false
  assert.equal(activity(agent, chat), 'Last · File changes · src/ui.js')
  work.push(claudeWork('assistant', {
    type: 'tool_use', id: 'b', name: 'Read', input: { file_path: '문서.md' },
  }))
  assert.equal(activity(agent, chat), 'Tool · Read · 문서.md')
  work[1].running = false
  chat.partial = 'Checking the preview'
  assert.equal(activity(agent, chat), chat.partial)
  work[1].running = true
  assert.equal(activity(agent, chat), 'Tool · Read · 문서.md\nChecking the preview')
  work.push({ kind: 'plan', detail: '✓ Inspect file\n→ Test preview' })
  assert.equal(activity(agent, chat), 'Test preview\nTool · Read · 문서.md')
  assert.equal(activity({ ...agent, retry: 'reconnecting' }, chat), undefined)
  chat.approval = { questions: [{ title: 'Which folder?', secret: true }] }
  assert.equal(activity({ status: 'blocked' }, chat), 'Which folder?\nTest preview')
  assert.equal(activity({ status: 'done', detail: 'Tests passed' }), 'Tests passed')
  chat.status = 'done'
  chat.messages.push({ body: 'All tests passed.\nNo changes needed.' })
  assert.equal(activity({ status: 'done' }, chat), chat.messages.at(-1).body)
})

test('Long office text expands on focus and clears the avatar in a narrow room', () => {
  const item = { id: 1, state: 'working', x: 100, y: 180, detail: '한글'.repeat(150) }
  const placed = (width, height) => bubbles([item], width, height, 2, [item]).get(item.id)
  assert.equal(placed(640, 460)['--lines'], 4)
  item.focus = true
  assert.equal(placed(640, 460)['--lines'], 8)
  const other = { x: 200, y: 90 }
  const blocked = { ...item, state: 'blocked', x: 45, y: 145 }
  const small = bubbles([blocked], 220, 140, 0.65, [blocked, other]).get(item.id)
  assert.ok(small['--lines'] >= 2)
  assert.ok(small.left >= 4 && small.left + small.width * 0.8 < (other.x - 10) * 0.65)
  assert.ok(small.top <= (blocked.y - 38) * 0.65)
})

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
