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
    x: -75,
    y: 24,
    height: 238,
    scale: 2.5,
    offsets: {
      'terminal:claude:child': { x: 17, y: 26 },
      'chat:gemini:acp.session:1': { x: 35, y: 22 },
    },
  }
  assert.equal(app.flowView(a), null)
  app.flowView(a, view)
  app.flowView(b, { ...view, open: false, height: 420, x: 55 })
  const restored = load()
  assert.deepEqual(restored.flowView(a), view)
  assert.deepEqual(restored.flowView(b), { ...view, open: false, height: 420, x: 55 })
  const offsets = Object.fromEntries(
    Array.from({ length: 300 }, (_, n) => ['terminal:codex:' + n, { x: n, y: Infinity }]),
  )
  restored.flowView(b, { offsets, scale: 42, height: 1 })
  const bounded = load().flowView(b)
  assert.equal(Object.keys(bounded.offsets).length, 256)
  assert.equal(bounded.scale, 5)
  assert.equal(bounded.height, 180)
  assert.deepEqual(bounded.offsets['terminal:codex:299'], { x: 299, y: 0 })
  assert.throws(() => restored.flowView('../other', view), /Invalid workspace/)
  for (let i = 0; i < 64; i++) restored.flowView(randomUUID(), view)
  assert.equal(load().flowView(a), null)
})
