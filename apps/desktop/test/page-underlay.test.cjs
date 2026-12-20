// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const test = require('node:test')
const underlay = require('../page-underlay.cjs')

function setup() {
  const desktop = { isDestroyed: () => false }
  const page = {
    throttled: true,
    getBackgroundThrottling() {
      return this.throttled
    },
    setBackgroundThrottling(value) {
      this.throttled = value
    },
    isDestroyed: () => false,
    getMediaSourceId(receiver) {
      assert.equal(receiver, desktop)
      return 'app-tab'
    },
  }
  const tab = {
    parent: desktop,
    covered: true,
    view: { webContents: page, getBounds: () => ({ width: 3840, height: 2160 }) },
  }
  const start = () => underlay.start(tab, desktop, 2)
  const ask = (overrides = {}, kind = 'display-capture', sender = page) => {
    const replies = []
    underlay.permission(sender, kind, (value) => replies.push(value), {
      securityOrigin: 'file:///',
      isMainFrame: true,
      mediaTypes: ['video'],
      ...overrides,
    })
    assert.equal(replies.length, 1)
    return replies[0]
  }
  return { tab, desktop, start, ask }
}
test('Only the pending tab can supply one video-only stream to the local shell', () => {
  const { ask, start } = setup()
  assert.equal(ask(), false)
  const { source, width, height } = start()
  assert.equal(source, 'app-tab')
  assert.ok(width * height <= 1500000)
  assert.equal(ask({ securityOrigin: 'https://example.org' }), false)
  assert.equal(ask({ isMainFrame: false }), false)
  assert.equal(ask({ mediaTypes: ['video', 'audio'] }), false)
  assert.equal(ask({ mediaTypes: ['audio'] }), false)
  assert.equal(ask({}, 'media'), false)
  assert.equal(ask({}, 'display-capture', setup().tab.view.webContents), false)
  assert.equal(ask(), true)
  assert.equal(ask(), false)
})
test('An uncovered, blocked, detached or closed page cannot start a stream', () => {
  const { tab, start, ask, desktop } = setup()
  start()
  assert.equal(tab.view.webContents.throttled, false)
  underlay.revoke(tab)
  assert.equal(tab.view.webContents.throttled, true)
  const handles = (securityOrigin) =>
    underlay.handles(tab.view.webContents, 'display-capture', { securityOrigin })
  assert.equal(handles('file:///'), true)
  assert.equal(handles('https://example.org'), false)
  assert.equal(ask(), false)
  start()
  tab.covered = false
  assert.equal(ask(), false)
  tab.covered = true
  start()
  tab.parent = null
  assert.equal(ask(), false)
  tab.parent = desktop
  start()
  tab.dialogs = { current: { kind: 'prompt' } }
  assert.equal(start(), undefined)
  assert.equal(ask(), false)
  tab.dialogs.current = null
  start()
  desktop.isDestroyed = () => true
  assert.equal(ask(), false)
})
