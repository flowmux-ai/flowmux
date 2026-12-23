// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { surfaceTitle, focusedTitle, sidebarDetails, shorten, elapsed, nextAgentTick } = require('../sidebar-details.cjs')

test('Agent clocks skip unchanged minutes and hours and resume seconds on a new status', () => {
  const list = [{ agent: { since: 0 } }]
  let ticks = 0
  for (let now = 0; now < 7_200_000; ticks++) {
    const next = nextAgentTick(list, now)
    assert.ok(next > now)
    assert.equal(elapsed(0, now), elapsed(0, next - 1))
    assert.notEqual(elapsed(0, now), elapsed(0, next))
    now = next
  }
  assert.equal(ticks, 120)
  assert.equal(elapsed(0, 7_200_000), '2h')
  assert.equal(nextAgentTick([], 0), Infinity)
  list.push({ agent: { since: 7_200_100 } }, { agent: { since: 7_200_900 } })
  assert.equal(nextAgentTick(list, 7_200_999), 7_202_000)
  assert.equal(nextAgentTick(list, 7_202_000), 7_203_000)
  assert.equal(elapsed(7_200_100, 7_202_000), '1s')
})
test('Expand cwd titles without changing user and program titles', () => {
  const t = { title: 'abcdefghijklmnopq...', kind: { type: 'terminal', cwd: '/a/abcdefghijklmnopqr' } }
  assert.equal(surfaceTitle(t), 'abcdefghijklmnopqr')
  assert.equal(surfaceTitle({ ...t, title_locked: true }), t.title)
  assert.equal(surfaceTitle({ ...t, title: 'vim' }), 'vim')
})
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
    new Map(),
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
  const same = sidebarDetails([pane('a', 'terminal'), pane('b', 'terminal')], new Map(), new Map())
  assert.deepEqual(
    same.paths.map((x) => x.text),
    ['.../dev/ws/flowmux', '.../dev/ws/flowmux'],
  )
  assert.equal(same.paths[0].title, '/home/dev/ws/flowmux')
  assert.equal(shorten('C:\\dev\\project'), 'C:\\dev\\project')
  assert.equal(shorten('C:\\Users\\dev\\team\\프로젝트'), '.../dev/team/프로젝트')
})
test('The focused tab title joins the workspace name only when nothing else shows it', () => {
  const shell = pane('shell', 'terminal')
  const lines = (p) => sidebarDetails([p], new Map(), new Map()).paths
  const title = (name, text) => {
    shell.content.surfaces[1].title = text
    return focusedTitle(name, shell, lines(shell))
  }
  assert.equal(title('Work', 'npm test'), 'npm test')
  assert.equal(title('Work', 'flowmux'), null)
  assert.equal(title('npm test', 'npm test'), null)
  const web = pane('web', 'browser')
  assert.equal(focusedTitle('Work', web, lines(web)), null)
  // An agent block hides the pane's own line, so its title is still needed.
  assert.equal(focusedTitle('Work', web, []), 'web')
  assert.equal(focusedTitle('Work', undefined, []), null)
})
test('Only four visible agent blocks suppress their own pane paths, in status and recency order', () => {
  const panes = ['a', 'b', 'c', 'd', 'e'].map((id) => pane(id, 'terminal'))
  const agents = new Map(panes.map((p, i) => [
    p.id,
    { name: p.id, status: ['idle', 'working', 'blocked', 'done', 'blocked'][i] },
  ]))
  agents.set('other-workspace', { name: 'codex', status: 'blocked' })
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
