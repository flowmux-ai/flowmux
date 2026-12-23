// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')

test('A switch shows at once, survives earlier host layouts, and yields to the host after three', async (t) => {
  const { hostLayout, switchTo } = await import('../src/switching.js')
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const leaf = (id, active, ...tabs) => ({ kind: 'leaf', id, content: { active, surfaces: tabs.map((id) => ({ id, title: id })) } })
  const layout = (current, focus, left, right, background) => ({
    current,
    spaces: [
      { id: 'one', name_locked: false, name: focus === 'l' ? left : right, focus, background, root: { kind: 'split', id: 's', first: leaf('l', left, 'a', 'b'), second: leaf('r', right, 'c', 'd') } },
      { id: 'two', focus: 'm', root: leaf('m', 'e', 'e') },
    ],
  })
  let shown
  const host = (...args) => hostLayout(layout(...args), (value) => (shown = value))
  const is = (...args) => assert.deepEqual(shown, layout(...args))
  switchTo({ id: 'a' })
  host('one', 'l', 'a', 'c')
  switchTo({ id: 'b' })
  is('one', 'l', 'b', 'c')
  switchTo({ id: 'd' })
  switchTo({ workspace: 'two' })
  is('two', 'r', 'b', 'd')
  // Layouts sent before the host applied each switch must not undo it.
  host('one', 'l', 'a', 'c')
  is('two', 'r', 'b', 'd')
  host('one', 'l', 'b', 'c')
  is('two', 'r', 'b', 'd')
  host('one', 'r', 'b', 'd')
  host('two', 'r', 'b', 'd')
  // Everything is confirmed, so a switch by another client shows.
  host('one', 'l', 'a', 'd')
  is('one', 'l', 'a', 'd')
  // Back and forth: the first layout still shows the final tab.
  switchTo({ id: 'b' })
  switchTo({ id: 'a' })
  host('one', 'l', 'b', 'd')
  is('one', 'l', 'a', 'd')
  host('one', 'l', 'a', 'd')
  // The host refused this one, and closed or background tabs change nothing.
  switchTo({ id: 'b' })
  is('one', 'l', 'b', 'd')
  t.mock.timers.tick(3000)
  is('one', 'l', 'a', 'd')
  switchTo({ id: 'closed' })
  is('one', 'l', 'a', 'd')
  t.mock.timers.tick(3000)
  host('two', 'l', 'a', 'd', 'source')
  switchTo({ id: 'b' })
  is('two', 'l', 'a', 'd', 'source')
})
