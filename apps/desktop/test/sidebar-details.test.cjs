// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { sidebarDetails, shorten } = require('../sidebar-details.cjs')
function pane(id, type) {
  return {
    id,
    content: {
      active: id,
      surfaces: [
        { id: 'hidden', kind: { cwd: '/hidden' } },
        { id, title: id, kind: { type, cwd: '/home/dev/ws/flowmux' } },
      ],
    },
  }
}
test('Workspace lines match active surfaces, pane recency and the native three-line cap', () => {
  const panes = [
    pane('web', 'browser'),
    pane('draft', 'editor'),
    pane('ssh', 'terminal'),
    pane('shell', 'terminal'),
  ]
  const { paths } = sidebarDetails(
    panes,
    [],
    new Map([
      ['ssh', 0],
      ['draft', 1],
    ]),
    { ssh: {} },
  )
  assert.deepEqual(
    paths.map((x) => x.text),
    ['SSH-ssh', 'Editor-draft', 'Browser-web'],
  )
  const same = sidebarDetails([pane('a', 'terminal'), pane('b', 'terminal')], [], new Map())
  assert.deepEqual(
    same.paths.map((x) => x.text),
    ['.../dev/ws/flowmux', '.../dev/ws/flowmux'],
  )
  assert.equal(same.paths[0].title, '/home/dev/ws/flowmux')
  assert.equal(shorten('C:\\dev\\project'), 'C:\\dev\\project')
  assert.equal(shorten('C:\\Users\\dev\\team\\프로젝트'), '.../dev/team/프로젝트')
})
test('Only four visible agent blocks suppress their own pane paths, in status and recency order', () => {
  const panes = ['a', 'b', 'c', 'd', 'e'].map((id) => pane(id, 'terminal'))
  const agents = panes.map((p, i) => ({
    p,
    t: p.content.surfaces[1],
    agent: { name: p.id, status: ['idle', 'working', 'blocked', 'done', 'blocked'][i] },
  }))
  const result = sidebarDetails(panes, agents, new Map([['e', 0]]))
  assert.deepEqual(
    result.entries.map((x) => x.agent.name),
    ['e', 'c', 'd', 'b'],
  )
  assert.equal(result.overflow, 1)
  assert.deepEqual(
    result.paths.map((x) => x.id),
    ['a'],
  )
})
