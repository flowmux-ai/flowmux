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

test('WebDriver punctuation never uses the code of an editing key', () => {
  const code = (key) => keyEvent(key, true, 0).windowsVirtualKeyCode
  assert.deepEqual([...`.'-(&%$#"!`].map(code), [190, 222, 189, 57, 55, 53, 52, 51, 222, 49])
  assert.deepEqual([...'\\|/ z9'].map(code), [220, 220, 191, 32, 90, 57])
  assert.equal(code('한'), 0)
  for (let c = 33; c < 127; c++) {
    const key = String.fromCharCode(c)
    assert.ok(code(key) >= 48, key)
    assert.equal(keyEvent(key, true, 0).text, key)
  }
})
