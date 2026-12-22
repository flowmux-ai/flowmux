// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { randomUUID } = require('node:crypto')
const fs = require('node:fs/promises')
const path = require('node:path')
const os = require('node:os')
const { profile } = require('../profile.cjs')

test('Session Flow restores each workspace independently and bounds the saved geometry', async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-session-view-'))
  t.after(() => fs.rm(root, { recursive: true, force: true }))
  const a = randomUUID(),
    b = randomUUID()
  const load = () => profile(root, true, {})
  const app = load()
  const view = {
    open: true,
    height: 238,
    zoom: 2.5,
    x: -75,
    y: 24,
    initialized: true,
    selected: 'claude:child',
  }
  const positions = {
    'claude:child': { x: 17, y: 26 },
    'gemini:acp.session:1': { x: 35, y: 22 },
  }
  assert.deepEqual(app.flowView(a), { view: null, positions: {} })
  app.flowView(a, view, positions)
  app.flowView(b, { ...view, open: false, height: 420, x: 55 })
  const restored = load()
  // Cameras stay local. Every workspace draws a session at the same position.
  assert.deepEqual(restored.flowView(a), { view, positions })
  assert.deepEqual(restored.flowView(b), { view: { ...view, open: false, height: 420, x: 55 }, positions })
  const many = Object.fromEntries(Array.from({ length: 2100 }, (_, n) => ['codex:' + n, { x: n, y: 0 }]))
  restored.flowView(b, { zoom: 42, height: 1, initialized: true, selected: '../x' }, {
    ...many,
    'codex:bad': { x: 1, y: Infinity },
    'claude:child': { x: 1, y: 2 },
  })
  const bounded = load().flowView(b)
  assert.equal(Object.keys(bounded.positions).length, 2000)
  assert.deepEqual(bounded.positions['claude:child'], { x: 1, y: 2 })
  assert.equal(bounded.positions['codex:bad'], undefined)
  assert.equal(bounded.view.zoom, 4)
  assert.equal(bounded.view.height, 180)
  assert.equal(bounded.view.selected, null)
  // The first desktop release measured its camera from the panel's centre.
  restored.flowView(b, { open: true, height: 300, scale: 2, x: -56, y: 28, offsets: { 'chat:codex:1': { x: 1, y: 1 } } })
  assert.deepEqual(load().flowView(b).view, { open: true, height: 300, zoom: 1, x: 0, y: 0, initialized: false, selected: null })
  assert.throws(() => restored.flowView('../other', view), /Invalid workspace/)
  for (let i = 0; i < 64; i++) restored.flowView(randomUUID(), view)
  assert.equal(load().flowView(a).view, null)
})
