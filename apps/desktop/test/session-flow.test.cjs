// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')

const load = () => import('../src/flow-scene.js')
const row = (sessionId, parentId, extra) => ({ provider: 'codex', sessionId, parentId, available: true, ...extra })

test('One fork shown by chats, history and hooks is two nodes, and unrelated families stay out', async () => {
  const { flowGraph } = await load()
  const graph = flowGraph({
    workspace: 'w',
    native: [
      row('parent', null, { title: 'Original' }),
      row('child', 'parent'),
      row('old-parent', null),
      row('old-child', 'old-parent'),
      { ...row('child', 'elsewhere'), provider: 'claude' },
      { ...row('elsewhere'), provider: 'claude' },
    ],
    saved: [
      { provider: 'codex', sessionId: 'parent', surface: 'a' },
      { provider: 'codex', sessionId: 'child', parentId: 'parent', surface: 'b' },
    ],
    // A restored chat has no thread until its view is mounted.
    open: [
      { provider: 'codex', surface: 'a', workspace: 'w', chat: true },
      { provider: 'codex', sessionId: 'child', surface: 'b', workspace: 'w', chat: true },
      { provider: 'codex', sessionId: 'old-child', surface: 'c', workspace: 'other' },
      { provider: 'claude', surface: 'd', workspace: 'w', chat: true },
    ],
  })
  assert.deepEqual(graph.nodes.map((n) => n.key), ['codex:child', 'codex:parent'])
  assert.deepEqual([...graph.lineage.parents], [['codex:child', 'codex:parent']])
  assert.deepEqual(graph.nodes.map((n) => n.running), ['b', 'a'])
  assert.deepEqual([...graph.anchors].sort(), ['codex:child', 'codex:parent'])
  assert.equal(graph.nodes[1].title, 'Original')
})

test('Any open member shows its whole family; missing history stays visible but unavailable', async () => {
  const { flowGraph } = await load()
  const native = [
    row('root', null),
    row('a', 'root', { available: false }),
    row('b', 'root'),
    row('c', 'b', { available: false, restore: 'b' }),
  ]
  const show = (open, hosted) => flowGraph({ workspace: 'w', native, saved: [], open, hosted })
  assert.equal(show([]).nodes.length, 0)
  const graph = show([{ provider: 'codex', sessionId: 'c', surface: 's', workspace: 'w' }], [
    { provider: 'codex', sessionId: 'b', instance: 'background' },
    { provider: 'codex', sessionId: 'root', local: 'tab' },
  ])
  const node = (id) => graph.nodes.find((n) => n.sessionId === id)
  assert.equal(graph.nodes.length, 4)
  assert.equal(node('a').available, false)
  assert.equal(node('b').detached.instance, 'background')
  assert.equal(node('root').detached, undefined)
  assert.equal(node('c').running, 's')
  assert.equal(node('c').available, true)
})

test('Lineage keeps the first parent and rejects cycles', async () => {
  const { Lineage } = await load()
  const g = new Lineage()
  assert.ok(g.link('a', 'b'))
  assert.ok(g.link('b', 'c'))
  assert.ok(g.link('a', 'b'))
  for (const [parent, child] of [['c', 'a'], ['a', 'a'], ['x', 'b']]) assert.equal(g.link(parent, child), false)
  assert.equal(g.parents.size, 2)
  g.link('x', 'y')
  assert.deepEqual(g.families().map((f) => f.length), [3, 2])
  assert.deepEqual(g.project(['c']).nodes(), ['a', 'b', 'c'])
  assert.deepEqual(g.project(['unknown']).nodes(), [])
})

test('Camera zooms about the cursor and fits with the GTK margins and limits', async () => {
  const { zoomAt, fit, screen } = await load()
  const camera = { x: 10, y: 20, zoom: 1 }
  const world = (c, p) => ({ x: (p.x - c.x) / c.zoom, y: (p.y - c.y) / c.zoom })
  const cursor = { x: 123, y: 85 }
  const next = zoomAt(camera, cursor, 2)
  assert.deepEqual(world(next, cursor), world(camera, cursor))
  assert.equal(zoomAt(camera, cursor, 1000).zoom, 4)
  assert.equal(zoomAt(camera, cursor, 0.0001).zoom, 0.1)
  assert.equal(zoomAt(camera, cursor, NaN), camera)
  assert.equal(fit(camera, [], 800, 300), camera)
  const single = fit(camera, [{ x: 99, y: -20 }, { x: NaN, y: 0 }], 800, 300)
  assert.equal(single.zoom, 2)
  assert.deepEqual(screen(single, { x: 99, y: -20 }), { x: 400, y: 150 })
})

test('Families settle about 105px apart, a held node stays put and packing closes gaps', async () => {
  const { Lineage, Layout, fit, screen } = await load()
  const g = new Lineage()
  g.link('a', 'b')
  g.link('a', 'c')
  const one = new Layout(), two = new Layout()
  one.sync(g)
  two.sync(g)
  assert.deepEqual(one.positions, two.positions)
  let steps = 0
  while (one.step(g)) assert.ok(++steps <= 300)
  const gap = (l, p, q) => Math.hypot(l.positions.get(p).x - l.positions.get(q).x, l.positions.get(p).y - l.positions.get(q).y)
  for (const child of ['b', 'c']) assert.ok(gap(one, 'a', child) > 80 && gap(one, 'a', child) < 140, String(gap(one, 'a', child)))
  two.drag('a', { x: 0, y: 0 })
  while (two.step(g, 'a'));
  assert.deepEqual(two.positions.get('a'), { x: 0, y: 0 })
  assert.equal(two.step(g), false)
  two.drag('a', { x: Infinity, y: 1 })
  assert.deepEqual(two.positions.get('a'), { x: 0, y: 0 })

  const forest = new Lineage(), layout = new Layout()
  for (let i = 0; i < 3; i++) {
    forest.link(i + '-p', i + '-q')
    layout.positions.set(i + '-p', { x: i * 9000, y: 0 })
    layout.positions.set(i + '-q', { x: i * 9000 + 105, y: 15 })
  }
  assert.ok(layout.pack(forest, 4))
  assert.equal(layout.pack(forest, 4), false)
  const xs = [...layout.positions.values()].map((p) => p.x)
  assert.equal(Math.max(...xs) - Math.min(...xs), 3 * 105 + 2 * 90)
  const camera = fit({ x: 0, y: 0, zoom: 1 }, layout.positions.values(), 1000, 250)
  for (const p of layout.positions.values()) {
    const { x, y } = screen(camera, p)
    assert.ok(x > 0 && x < 1000 && y > 0 && y < 250)
  }
})

test('Titles never overlap; the selected one wins and every node stays', async () => {
  const { placeLabels } = await load()
  const crowd = new Map(Array.from({ length: 20 }, (_, i) => [String(i), { x: 300 + (i % 5) * 20, y: 70 + Math.floor(i / 5) * 25 }]))
  const labels = placeLabels(crowd, { width: 800, height: 260, zoom: 1, selected: '19', anchors: new Set() })
  assert.equal([...labels.keys()][0], '19')
  assert.ok(labels.size < 20)
  const boxes = [...labels.values()]
  for (const [i, a] of boxes.entries())
    for (const b of boxes.slice(i + 1)) assert.ok(a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y)
  const apart = new Map(Array.from({ length: 20 }, (_, i) => [String(i), { x: 100 + i * 200, y: 100 }]))
  assert.equal(placeLabels(apart, { width: 4200, height: 260, zoom: 1, anchors: new Set() }).size, 20)
})

test('Twinkling stars are eight distinct stars with bounded phases', async () => {
  const { twinkles, pulse } = await load()
  for (const seed of [0, 1, 149, 2 ** 32 - 1]) {
    const stars = twinkles(seed)
    assert.equal(new Set(stars).size, 8)
    for (const star of stars) for (let t = 0; t < 10; t += 0.1) assert.ok(pulse(star, t) >= 0 && pulse(star, t) <= 1)
  }
  assert.notEqual(pulse(1, 1), pulse(38, 1))
})
