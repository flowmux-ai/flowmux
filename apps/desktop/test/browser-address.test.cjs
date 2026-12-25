// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const Module = require('node:module')
const load = Module._load
Module._load = (name, ...rest) => (name === 'electron' ? {} : load(name, ...rest))
const { normalize, partitionFor, signInMessage } = require('../browser.cjs')
Module._load = load

test('Address bar text follows GTK normalize_uri', () => {
  for (const [raw, url] of [
    ['', 'about:blank'],
    ['   ', 'about:blank'],
    ['ABOUT:BLANK', 'about:blank'],
    ['HTTPS://example.com/path', 'https://example.com/path'],
    ['http://example.com', 'http://example.com/'],
    ['localhost:3000', 'http://localhost:3000/'],
    ['127.0.0.1:8080/x', 'http://127.0.0.1:8080/x'],
    ['[::1]:5173', 'http://[::1]:5173/'],
    [' example.com ', 'https://example.com/'],
    ['docs.gtk.org/gtk4/', 'https://docs.gtk.org/gtk4/'],
    ['hello world', 'https://www.google.com/search?q=hello+world'],
    ['http', 'https://www.google.com/search?q=http'],
    ['a&b=c#d', 'https://www.google.com/search?q=a%26b%3Dc%23d'],
  ])
    assert.equal(normalize(raw), url, raw)
})

test('Address bar refuses local files and non-web schemes', () => {
  for (const raw of [
    'file:///etc/passwd',
    'FILE:///tmp/x.html',
    '/tmp/x.html',
    '~/x.html',
    './x.html',
    '../x.html',
  ])
    assert.throws(() => normalize(raw), /Local files/, raw)
  assert.throws(() => normalize('about:settings'), /HTTP or HTTPS/)
  // Unknown schemes fall back to a search instead of running.
  assert.match(normalize('javascript:alert(1)'), /^https:\/\/www\.google\.com\/search\?q=/)
})

test('Pages may open their own blob: documents but not data:, file: or credentials', () => {
  const { popupAddress } = require('../browser.cjs')
  for (const url of ['', 'about:blank', 'https://example.com/', 'blob:https://example.com/0-1'])
    assert.equal(popupAddress(url), true, url)
  for (const url of [
    'blob:null/0-1',
    'blob:file:///0-1',
    'data:text/html,<p>x',
    'file:///etc/passwd',
    'https://user:pass@example.com/',
    'javascript:alert(1)',
  ])
    assert.equal(popupAddress(url), false, url)
})

test('Browser profile labels choose separate stores for new tabs', () => {
  const engine = (kind, name) => ({ default_browser_engine: { kind, name } })
  assert.equal(partitionFor({}), 'persist:flowmux-browser')
  assert.equal(partitionFor(engine('webkit')), 'persist:flowmux-browser')
  assert.equal(partitionFor(engine('chrome')), 'persist:flowmux-browser-chrome')
  assert.equal(partitionFor(engine('firefox')), 'persist:flowmux-browser-firefox')
  const work = partitionFor(engine('custom', 'Work'))
  assert.match(work, /^persist:flowmux-browser-custom-[0-9a-f]{16}$/)
  assert.notEqual(work, partitionFor(engine('custom', '../Work')))
  assert.equal(partitionFor({ persist_browser_session: false }), 'preview')
  assert.equal(
    partitionFor({ ...engine('chrome'), persist_browser_session: false }),
    'preview-chrome',
  )
})

test('Sign in names the site or the proxy that asks', () => {
  const auth = { isProxy: false, host: 'a.test', port: 8443, realm: 'Staging' }
  assert.equal(
    signInMessage('https://a.test:8443/x?y', auth),
    'https://a.test:8443 requires a user name and password.\nIt says: “Staging”',
  )
  assert.equal(
    signInMessage('https://a.test/', { isProxy: true, host: 'proxy.test', port: 3128, realm: '' }),
    'The proxy server proxy.test:3128 requires a user name and password.',
  )
})
