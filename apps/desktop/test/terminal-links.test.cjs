// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const test = require('node:test')
const { Terminal } = require('@xterm/xterm')
const { terminalLinks } = require('../terminal-links.cjs')

async function grid(t, text, cols = 80) {
  const term = new Terminal({ cols, rows: 6 })
  t.after(() => term.dispose())
  await new Promise(done => term.write(text, done))
  return term
}

test('A URL longer than 2048 characters has the same range on every row, even across scrollback and reflow', async t => {
  const url = 'https://example.org/report?q=' + 'abc123'.repeat(480) + '#end'
  const term = await grid(t, '링크 (' + url + ').\r\n', 63)
  for (const cols of [63, 94]) {
    term.resize(cols, 6)
    const length = 6 + url.length
    const end = { x: (length - 1) % cols + 1, y: Math.ceil(length / cols) }
    for (let y = 1; y <= end.y; y++) {
      const [link] = terminalLinks(term.buffer.active, y)
      assert.equal(link?.text, url)
      assert.deepEqual(link.range, { start: { x: 7, y: 1 }, end })
    }
  }
})

test('Explicit newlines, indentation, wide glyphs and soft wraps map to one URL', async t => {
  const parts = ['https://example.org/docs/', '한글?term=' + 'a'.repeat(45), '&page=13#end']
  const term = await grid(t, 'e\u0301 (' + parts.join('\r\n  ') + ').', 32)
  for (const y of [1, 2, 3, 4]) {
    const [link] = terminalLinks(term.buffer.active, y)
    assert.equal(link?.text, parts.join(''))
    assert.deepEqual(link.range, { start: { x: 4, y: 1 }, end: { x: 14, y: 4 } })
  }
})

test('A TUI can wrap a token at the last column using CRLF', async t => {
  const first = 'https://example.org/file/abcdef'
  const term = await grid(t, first + '\r\nghi', first.length)
  for (const y of [1, 2]) assert.equal(terminalLinks(term.buffer.active, y)[0].text, first + 'ghi')
})

test('Separate links, prompts and prose remain separate, and unsupported destinations stay inactive', async t => {
  const a = 'https://example.org/path'
  const b = 'http://localhost:8080/next'
  const term = await grid(t, [a, b, 'Next command', a + ' ' + b, '$ echo hello',
    'file:///tmp/url https://user:pass@example.org', '', a + 'x'.repeat(8192)].join('\r\n'))
  const urls = y => terminalLinks(term.buffer.active, y).map(link => link.text)
  assert.deepEqual(urls(1), [a])
  assert.deepEqual(urls(2), [b])
  assert.deepEqual(urls(3), [])
  assert.deepEqual(urls(4), [a, b])
  for (const y of [5, 6, 7, 8, 50]) assert.deepEqual(urls(y), [])
})

test('A hard break does not append a shell prompt, assignment or a new host suffix', async t => {
  const url = 'https://example.org/' + 'a'.repeat(50)
  const term = await grid(t, [
    url, 'TOKEN=not-part-of-url', url, '# echo', url, '/home/me $ pwd',
    'https://example.org', '.other.test/page', '[http://[::1]]',
  ].join('\r\n'))
  for (const y of [1, 3, 5]) assert.equal(terminalLinks(term.buffer.active, y)[0].text, url)
  assert.equal(terminalLinks(term.buffer.active, 7)[0].text, 'https://example.org')
  assert.equal(terminalLinks(term.buffer.active, 9)[0].text, 'http://[::1]')
})

test('Balanced parentheses belong to a URL and surrounding ones do not', async t => {
  const url = 'https://en.wikipedia.org/wiki/Rust_(programming_language)'
  const other = 'https://example.org/a'
  const term = await grid(t, [url, '(' + url + ')', '(' + other + ')(' + other + ')', '',
    url.slice(0, 48), url.slice(48), ''].join('\r\n'))
  const urls = y => terminalLinks(term.buffer.active, y).map(link => link.text)
  assert.deepEqual(urls(1), [url])
  assert.deepEqual(urls(2), [url])
  assert.deepEqual(urls(3), [other, other])
  const wrapped = await grid(t, url, 40)
  assert.equal(terminalLinks(wrapped.buffer.active, 2)[0].text, url)
  const broken = await grid(t, url.slice(0, 48) + '\r\n' + url.slice(48), 48)
  assert.equal(terminalLinks(broken.buffer.active, 1)[0].text, url)
  const start = Date.now()
  await grid(t, '').then(() => {
    const text = 'https://a.b/' + '(a'.repeat(4000)
    const line = { translateToString: () => text, length: 1, getCell: () => ({ getChars: () => 'a', getWidth: () => 1 }) }
    terminalLinks({ length: 2, getLine: () => line }, 1)
  })
  assert.ok(Date.now() - start < 2000)
})
