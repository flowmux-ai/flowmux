// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const { EventEmitter } = require('node:events')
const { setImmediate: tick } = require('node:timers/promises')
const { watch, check } = require('../before-unload.cjs')
const { PageDialogs } = require('../page-dialogs.cjs')

function fixture(frames) {
  const root = { origin: 'https://example.org' }
  root.framesInSubtree = [root, ...frames]
  const wc = Object.assign(new EventEmitter(), {
    mainFrame: root,
    ipc: new EventEmitter(),
    isDestroyed: () => false,
    getURL: () => 'https://example.org/edit?private=1',
    executeJavaScriptInIsolatedWorld: async () => false,
  })
  const tab = { view: { webContents: wc } }
  watch(tab, 'tab1', () => {})
  return { tab, wc }
}
test('Frame probes stop after the first dirty batch and approval never probes twice', async () => {
  let active = 0,
    peak = 0,
    total = 0
  const { tab, wc } = fixture(
    Array.from({ length: 100 }, (_, index) => ({
      async executeJavaScript() {
        total++
        peak = Math.max(peak, ++active)
        await tick()
        active--
        return index === 10
      },
    })),
  )
  const result = await check(tab)
  assert.equal(result.site, 'example.org')
  assert.equal(peak, 8)
  assert.equal(total, 16)
  assert.deepEqual(await check(tab, result.key), { key: result.key })
  wc.emit('did-frame-navigate')
  assert.match((await check(tab, result.key)).problem, /changed/)
  assert.equal(total, 16)
})

test('A pending question cancels outstanding close checks without starting another batch', async () => {
  let calls = 0
  const { tab, wc } = fixture(
    Array.from({ length: 50 }, () => ({
      async executeJavaScript() {
        if (++calls === 1)
          wc.ipc.emit('browser:dialog', { senderFrame: wc.mainFrame }, 'alert', 'Message', '')
        await tick()
        return false
      },
    })),
  )
  const dialogs = new PageDialogs(wc, () => {})
  assert.match((await check(tab)).problem, /pending browser dialog/)
  dialogs.cancel()
  await tick()
  assert.ok(calls <= 8)
  assert.deepEqual(await check(tab), { key: tab.documentKey })
})

test('An interrupted check keeps the tab and hides the frame error', async () => {
  const { tab } = fixture([
    {
      async executeJavaScript() {
        throw Error('private page data')
      },
    },
  ])
  const result = await check(tab)
  assert.match(result.problem, /Try closing/)
  assert.doesNotMatch(result.problem, /private/)
  assert.equal(result.key, undefined)
})
