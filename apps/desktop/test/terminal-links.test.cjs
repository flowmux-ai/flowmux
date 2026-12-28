// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const test = require('node:test')
const { Terminal } = require('@xterm/xterm')
const { terminalLinks, terminalPaths, pathCandidates } = require('../terminal-links.cjs')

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

test('File names in prose, compiler output and soft wraps become candidates with their cells', async t => {
  const term = await grid(t, [
    'see README.md. (src/a.rs)를 "b c.txt" ~/x.png',
    '  --> src/main.rs:10:5 (draft(v2)).md, [id]',
    '한글/' + 'a'.repeat(75) + '글.md next',
    'file:///tmp/url https://example.org/a.md',
  ].join('\r\n'))
  const found = y => terminalPaths(term.buffer.active, y).map(path => path.text)
  assert.deepEqual(found(1), ['see', 'README.md', '(src/a.rs)를', 'b c.txt', '~/x.png'])
  assert.deepEqual(found(2), ['--', 'src/main.rs:10:5', '(draft(v2)).md'])
  for (const [y, name] of [[1, 'src/a.rs'], [2, 'draft(v2)']])
    assert.equal(pathCandidates(term.buffer.active, terminalPaths(term.buffer.active, y)[2])[1].text, name)
  assert.deepEqual(terminalPaths(term.buffer.active, 1)[1].range, { start: { x: 5, y: 1 }, end: { x: 13, y: 1 } })
  // The wide glyph does not fit in the last cell of the first row.
  const wrapped = '한글/' + 'a'.repeat(75) + '글.md'
  assert.deepEqual(found(3), [wrapped])
  assert.deepEqual(found(4), [wrapped, 'next'])
  assert.deepEqual(terminalPaths(term.buffer.active, 4)[0].range, { start: { x: 1, y: 3 }, end: { x: 5, y: 4 } })
  assert.deepEqual(found(5), ['file', 'https'])
  const start = Date.now()
  const line = { translateToString: () => '(a'.repeat(4000), length: 1, getCell: () => ({ getChars: () => 'a', getWidth: () => 1 }) }
  terminalPaths({ length: 1, getLine: n => n === 0 ? line : undefined }, 1)
  assert.ok(Date.now() - start < 2000)
})

test('A wide glyph that fits exactly before another wide glyph survives wrapping', async t => {
  const name = 'src/한글문서.md'
  const term = await grid(t, name, 8)
  for (const y of [1, 2]) {
    const [link] = terminalPaths(term.buffer.active, y)
    assert.equal(link.text, name)
    assert.deepEqual(link.range, { start: { x: 1, y: 1 }, end: { x: 7, y: 2 } })
  }
})

test('Every fragment of a hard and soft wrapped diagnostic resolves to the same cells after reflow', async t => {
  const parts = ['docs/', '하위/', 'very-long-source-name.', 'rs:12:5']
  const term = await grid(t, '참고 ' + parts.join('\r\n  ') + ', next', 14)
  for (const cols of [14, 30]) {
    term.resize(cols, 6)
    const buffer = term.buffer.active
    const end = cols === 14 ? 5 : 4
    for (let y = 1; y <= end; y++) {
      const tokens = terminalPaths(buffer, y)
      const choices = pathCandidates(buffer, y === 1 ? tokens.at(-1) : tokens[0])
      assert.equal(choices[0].text, parts.join(''))
      assert.deepEqual(choices[0].range, { start: { x: 6, y: 1 }, end: { x: 9, y: end } })
      assert.deepEqual(choices[0].segments.map(s => s.start.x), [6, 3, 3, 3])
      assert.equal(choices[0].segments[2].end.x, cols === 14 ? 10 : 24)
    }
  }
})

test('Adjacent files, prompts, quoted names and blank lines are independent', async t => {
  const term = await grid(t, [
    'one.md', 'two.txt', '$ echo', '', '"a b/사진.png"', 'src/ma', '  in.rs', '', 'README',
  ].join('\r\n'))
  const buffer = term.buffer.active
  const names = y => pathCandidates(buffer, terminalPaths(buffer, y)[0]).map(c => c.text)
  assert.deepEqual(names(1), ['one.md'])
  assert.deepEqual(names(2), ['two.txt'])
  assert.deepEqual(names(5), ['a b/사진.png'])
  assert.deepEqual(names(6), ['src/main.rs', 'src/ma'])
  assert.deepEqual(names(7), ['src/main.rs', 'in.rs'])
  assert.deepEqual(names(9), ['README'])
})

test('A long listing has a bounded hover cost independent of scrollback length', async t => {
  const term = await grid(t, 'file.txt\r\n'.repeat(800))
  const buffer = term.buffer.active
  let reads = 0
  const counted = { length: buffer.length, getLine(n) { reads++; return buffer.getLine(n) } }
  const choices = pathCandidates(counted, terminalPaths(counted, 400)[0])
  assert.deepEqual(choices.map(p => p.text), ['file.txt'])
  assert.ok(reads < 20, reads)
})

test('Only existing readable text and image files open from a terminal', async t => {
  const fs = require('node:fs'), os = require('node:os'), path = require('node:path')
  const { terminalFiles } = require('../terminal-files.cjs')
  const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-paths-')))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  fs.mkdirSync(path.join(dir, 'sub'))
  const text = path.join(dir, 'sub', 'main.rs')
  fs.writeFileSync(text, 'fn main() {}\n')
  fs.writeFileSync(path.join(dir, 'a.png'), Buffer.from([0, 1]))
  fs.writeFileSync(path.join(dir, 'tool'), Buffer.from([0x7f, 0x45, 0, 0]))
  assert.deepEqual(await terminalFiles(dir, ['sub/main.rs#L1', '', 'a\x00.png', '\\\\server\\share', 'x'.repeat(8193)]),
    [text, null, null, null, null])
  assert.deepEqual(
    await terminalFiles(dir, ['sub/main.rs', 'sub/main.rs:10:5', text, 'a.png', 'sub', 'tool', 'missing.md', '//server/a', null]),
    [text, text, text, path.join(dir, 'a.png'), null, null, null, null, null],
  )
  if (process.platform === 'win32') return
  fs.symlinkSync(text, path.join(dir, 'link.rs'))
  fs.writeFileSync(path.join(dir, 'secret'), 'x', { mode: 0 })
  require('node:child_process').execFileSync('mkfifo', [path.join(dir, 'pipe')])
  assert.deepEqual(await terminalFiles(dir, ['link.rs', 'secret', 'pipe']), [text, process.getuid() ? null : path.join(dir, 'secret'), null])
})
