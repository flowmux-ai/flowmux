// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { listenAddress, timeouts, checkUrl, keyEvent } = require('../webdriver.cjs')

test('WebDriver listens on numeric loopback only and keeps finite timeouts', () => {
  assert.deepEqual(listenAddress('127.0.0.1:4444'), { host: '127.0.0.1', port: 4444 })
  assert.deepEqual(listenAddress('[::1]:4444'), { host: '::1', port: 4444 })
  for (const bad of [
    '0.0.0.0:4444',
    'localhost:4444',
    '127.0.0.1:0',
    '127.0.0.256:1',
    '10.0.0.1:4444',
  ])
    assert.throws(() => listenAddress(bad), /loopback/)
  const old = { script: 30000, pageLoad: 300000, implicit: 0 }
  assert.deepEqual(timeouts(old, { implicit: 500 }), { ...old, implicit: 500 })
  for (const bad of [{ implicit: 300001 }, { script: null }, { pageLoad: 1.5 }, { other: 1 }])
    assert.throws(
      () => timeouts(old, bad),
      (e) => e.error === 'invalid argument',
    )
  assert.equal(checkUrl('https://example.com'), 'https://example.com/')
  assert.equal(checkUrl('about:blank'), 'about:blank')
  for (const bad of ['file:///etc/passwd', 'javascript:alert(1)', 'not a url'])
    assert.throws(
      () => checkUrl(bad),
      (e) => e.error === 'invalid argument',
    )
})

test('WebDriver keys become trusted key events with text only when typed', () => {
  assert.deepEqual(keyEvent('a', true, 0), {
    type: 'keyDown',
    key: 'a',
    modifiers: 0,
    windowsVirtualKeyCode: 65,
    text: 'a',
    unmodifiedText: 'a',
  })
  assert.equal(keyEvent('\uE007', true, 0).text, '\r')
  assert.equal(keyEvent('\uE007', false, 0).type, 'keyUp')
  assert.equal(keyEvent('\uE004', true, 0).type, 'rawKeyDown')
  // Control+A is a shortcut, not text.
  assert.equal(keyEvent('a', true, 2).text, undefined)
  assert.equal(keyEvent('\uE03C', true, 0).key, 'F12')
  assert.throws(
    () => keyEvent('\uE05D', true, 0),
    (e) => e.error === 'unsupported operation',
  )
})
