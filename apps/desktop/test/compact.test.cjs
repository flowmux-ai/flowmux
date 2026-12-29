// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { Terminal } = require('@xterm/xterm')
const { compactRows, compactHistory, rowReader, searchText } = require('../compact.cjs')
const { lineText, outputScanner, outputMatch } = require('../scrollback.cjs')

const write = (term, data) => new Promise((done) => term.write(data, done))
function content(term) {
  const b = term.buffer.normal
  const cell = b.getNullCell()
  return Array.from({ length: b.length }, (_, i) => {
    const row = b.getLine(i)
    return [row.isWrapped, row.translateToString(), lineText(row, term.cols, cell)]
  })
}
test('hidden history retains all xterm cells through reads, reflow and recycling', async (t) => {
  const pair = Array.from({ length: 2 }, () => new Terminal({ cols: 96, rows: 8, scrollback: 120 }))
  t.after(() => pair.forEach((term) => term.dispose()))
  const [control, hidden] = pair
  const records = Array.from(
    { length: 160 },
    (_, i) =>
      i +
      '\x1b[32m한글👋e\u0301\x1b[0m\x1b[4:3;48;2;2;30;140m' +
      'sample'.repeat(i % 21) +
      '\x1b[0m\r\n',
  ).join('')
  for (const term of pair) await write(term, records)
  const lines = hidden._core.buffers.normal.lines
  const before = Array.from({ length: lines.length }, (_, i) => lines.get(i)._data.slice())
  assert.ok(compactRows(hidden, 0, 200) >= 120 * 96 * 5)
  assert.equal(compactRows(hidden, 0, 200), 0)
  for (let i = 0; i < lines.length; ++i) {
    if (i >= 120) assert.ok(Object.getOwnPropertyDescriptor(lines.get(i), '_data').writable)
    assert.deepEqual(lines.get(i)._data, before[i])
  }
  assert.deepEqual(content(hidden), content(control))
  for (const cols of [60, 128, 96]) {
    assert.ok(compactRows(hidden, 0, 200) > 0)
    for (const term of pair) {
      await write(term, 'updated\r\n'.repeat(23))
      term.resize(cols, 12)
    }
    assert.deepEqual(content(hidden), content(control))
  }
  assert.ok(compactRows(hidden, 0, 200) > 0)
  for (const term of pair) await write(term, records)
  assert.deepEqual(content(hidden), content(control))
})
test('highly varied attributes, live viewport and unknown formats stay untouched', async (t) => {
  const term = new Terminal({ cols: 80, rows: 2 })
  t.after(() => term.dispose())
  await write(
    term,
    Array.from({ length: 80 }, (_, i) => '\x1b[38;5;' + i + 'mX').join('') + '\r\nend\r\n',
  )
  assert.equal(compactRows(term, 0, 10), 0)
  assert.equal(compactRows({}, 0, 100), 0)
})

test('short and empty lines compress repeated trailing cells and restore exact colors', async (t) => {
  const term = new Terminal({ cols: 160, rows: 2, scrollback: 40 })
  t.after(() => term.dispose())
  await write(term, ('한글\x1b[42m' + ' '.repeat(156) + '\x1b[0m\r\n\r\n').repeat(12))
  const lines = term._core.buffers.normal.lines
  const before = Array.from({ length: 23 }, (_, i) => lines.get(i)._data.slice())
  assert.ok(compactRows(term, 0, 23) > 23 * 160 * 10)
  for (const [i, original] of before.entries()) assert.deepEqual(lines.get(i)._data, original)
})

test('plain history omits null padding and preserves spaces, empty rows and Latin-1', async (t) => {
  const term = new Terminal({ cols: 96, rows: 2 })
  t.after(() => term.dispose())
  const short = 'Résumé ÿ  '
  await write(term, 'x'.repeat(96) + '\r\n' + short + '\r\n\r\na\x1b[3Cb\r\nend\r\n')
  const lines = term._core.buffers.normal.lines
  const before = [0, 1, 2, 3].map((i) => lines.get(i)._data.slice())
  for (let round = 0; round < 2; round++) {
    assert.equal(compactRows(term, 0, 4), 4 * 96 * 12 - (96 + short.length + 5))
    const read = rowReader()
    for (const [i, text] of ['x'.repeat(96), short, '', 'a   b'].entries()) {
      const row = term.buffer.normal.getLine(i)
      assert.equal(searchText(row, read), text)
      assert.deepEqual(read(row)._line._data, before[i])
    }
    assert.equal(compactRows(term, 0, 4), 0)
    for (const [i, original] of before.entries()) assert.deepEqual(lines.get(i)._data, original)
  }
})

test('hidden output compacts across circular trims and stops on remount', async (t) => {
  const term = new Terminal({ cols: 80, rows: 4, scrollback: 300 })
  t.after(() => term.dispose())
  const callbacks = new Set()
  global.requestIdleCallback = (fn) => {
    callbacks.add(fn)
    return fn
  }
  global.cancelIdleCallback = (fn) => callbacks.delete(fn)
  t.after(() => {
    delete global.requestIdleCallback
    delete global.cancelIdleCallback
  })
  function slice() {
    assert.equal(callbacks.size, 1)
    const [fn] = callbacks
    callbacks.delete(fn)
    fn({ timeRemaining: () => 0 })
  }
  await write(term, 'first\r\n'.repeat(304))
  const stop = compactHistory(term)
  slice()
  await write(term, 'second\r\n'.repeat(180))
  slice()
  slice()
  slice()
  assert.equal(callbacks.size, 0)
  assert.equal(compactRows(term, 0, 300), 0)
  assert.equal(term.buffer.normal.getLine(0).translateToString(true), 'first')
  assert.equal(term.buffer.normal.getLine(299).translateToString(true), 'second')
  await write(term, 'pending\r\n'.repeat(128))
  assert.equal(compactRows(term, 172, 300), 0)
  stop()
  const cancel = compactHistory(term)
  assert.equal(callbacks.size, 1)
  cancel()
  await write(term, 'live\r\n'.repeat(150))
  assert.equal(callbacks.size, 0)
  assert.ok(compactRows(term, 0, 300) > 0)
})

test('Search and colored snapshots do not unpack the whole hidden history', async (t) => {
  const term = new Terminal({ cols: 80, rows: 3, scrollback: 500 })
  t.after(() => term.dispose())
  const text = Array.from({ length: 64 }, (_, i) =>
    '\x1b[32m' + 'a'.repeat(i + 1) + '\x1b[0m' + 'É'.repeat(78 - i) +
    '한글👋e\u0301\x1b[4:3m◎\x1b[0m\r\n',
  ).join('')
  await write(term, text + 'end\r\n'.repeat(5))
  const buffer = term.buffer.normal
  const before = content(term)
  assert.ok(compactRows(term, 0, 128) > 128 * 80 * 9)
  const scan = outputScanner('é한글', false)
  const read = rowReader()
  const cell = buffer.getNullCell()
  let hits = 0
  for (let i = buffer.length - 1; i >= 0; i--) {
    const row = read(buffer.getLine(i))
    assert.deepEqual([row.isWrapped, row.translateToString(), lineText(row, term.cols, cell)], before[i])
    if (scan(buffer, i)) {
      assert.equal(outputMatch(buffer, i, 'é한글', false).end, i + 1)
      hits++
    }
  }
  assert.equal(hits, 64)
  assert.equal(compactRows(term, 0, 128), 0)
  assert.deepEqual(content(term), before)
})

test('single-width search matches xterm across attribute runs, holes and repeated tails', async (t) => {
  const term = new Terminal({ cols: 96, rows: 3, scrollback: 500 })
  t.after(() => term.dispose())
  const text = []
  for (let i = 1; i <= 64; i++) {
    const prefix = 'x'.repeat(i)
    text.push(prefix + '\x1b[3Cÿ ', '\x1b[31m' + prefix + '\x1b[0m\x1b[4Cÿ  ')
    text.push('\x1b[33m' + prefix + 'é'.repeat(96 - i) + '\x1b[0m')
    text.push(prefix + '界ü', '')
  }
  await write(term, text.join('\r\n') + '\r\nend\r\n\r\n')
  const b = term.buffer.normal
  const expected = text.map((_, i) => b.getLine(i).translateToString(true))
  const cells = content(term)
  assert.ok(compactRows(term, 0, text.length) > 0)
  const read = rowReader()
  const cell = b.getNullCell()
  for (const [i, value] of expected.entries()) {
    const row = b.getLine(i)
    assert.equal(searchText(row, read), value)
    assert.equal(lineText(read(row), term.cols, cell), cells[i][2])
  }
  assert.equal(compactRows(term, 0, text.length), 0)
})

test('visible history compacts only while idle at the bottom and keeps recent lines', async (t) => {
  const term = new Terminal({ cols: 96, rows: 5, scrollback: 512 })
  let idle
  global.requestIdleCallback = (fn) => {
    assert.equal(idle, undefined)
    return (idle = fn)
  }
  global.cancelIdleCallback = () => { idle = undefined }
  const stop = compactHistory(term, true)
  t.after(() => {
    stop()
    term.dispose()
    delete global.requestIdleCallback
    delete global.cancelIdleCallback
  })
  const slice = () => {
    const fn = idle
    idle = undefined
    fn({ timeRemaining: () => 0 })
  }
  const waitForQuiet = () => {
    t.mock.timers.enable({ apis: ['setTimeout'] })
    slice()
    assert.equal(idle, undefined)
    t.mock.timers.tick(500)
    t.mock.timers.reset()
    assert.ok(idle)
  }
  const text = Array.from({ length: 540 }, (_, i) => '한글 ' + i + '\r\n').join('')
  await write(term, text)
  const lines = term._core.buffers.normal.lines
  const packed = (i) => !!Object.getOwnPropertyDescriptor(lines.get(i), '_data').get
  assert.ok(idle)
  assert.equal(packed(0), false)
  term.scrollToTop()
  slice()
  assert.equal(packed(0), false)
  assert.equal(idle, undefined)
  term.scrollToBottom()
  waitForQuiet()
  assert.equal(packed(0), false)
  slice()
  slice()
  assert.equal(idle, undefined)
  assert.equal(packed(255), true)
  assert.equal(packed(256), false)
  await write(term, 'more\r\n'.repeat(128))
  waitForQuiet()
  slice()
  assert.equal(packed(255), true)
  assert.equal(packed(256), false)
  assert.equal(term.buffer.normal.getLine(0).translateToString(true), '한글 152')
  await write(term, text)
  t.mock.timers.enable({ apis: ['setTimeout'] })
  slice()
  stop()
  t.mock.timers.tick(500)
  assert.equal(idle, undefined)
})

test('A large visible backlog keeps compacting even when new output arrives', async (t) => {
  const term = new Terminal({ cols: 256, rows: 5, scrollback: 5000 })
  let idle
  global.requestIdleCallback = fn => (idle = fn)
  global.cancelIdleCallback = () => { idle = undefined }
  const stop = compactHistory(term, true)
  t.after(() => {
    stop()
    term.dispose()
    delete global.requestIdleCallback
    delete global.cancelIdleCallback
  })
  await write(term, 'row\r\n'.repeat(4200))
  idle({ timeRemaining: () => 0 })
  assert.equal(compactRows(term, 0, 128), 0)
  assert.ok(compactRows(term, 128, 256) > 0)
})

test('mixed-width records stay independent through scans, edits, repacking and reflow', async (t) => {
  const terms = [0, 1].map(() => new Terminal({ cols: 120, rows: 5, scrollback: 420 }))
  t.after(() => terms.forEach((term) => term.dispose()))
  const [control, compact] = terms
  const text = Array.from({ length: 417 }, (_, i) => {
    const glyph = ['한글🐈', 'e\u0301', '\x1b[4:3m界\x1b[0m', 'plain'][i % 4]
    return '\x1b[36m' + i + '\x1b[0m' + 'x'.repeat(i % 32) + glyph + 'abc'.repeat(20) + '\r\n'
  }).join('')
  for (const term of terms) await write(term, text)
  const b = compact.buffer.normal
  const lines = compact._core.buffers.normal.lines
  assert.ok(compactRows(compact, 0, 420) > 400 * 120 * 9)
  const read = rowReader()
  for (let i = b.baseY - 1; i >= 0; i--) {
    const expected = control.buffer.normal.getLine(i).translateToString(true)
    assert.equal(searchText(b.getLine(i), read), expected)
  }
  const plain = lines.get(3)
  assert.ok(Object.getOwnPropertyDescriptor(plain, '_combined').get)
  assert.ok(Object.getOwnPropertyDescriptor(plain, '_extendedAttrs').get)
  // A recycled line can acquire side data before its first cell write.
  plain._combined[4] = 'e\u0301'
  assert.equal(lines.get(7)._combined[4], undefined)
  delete plain._combined[4]
  for (let pass = 0; pass < 2; pass++) {
    for (let i = pass; i < b.baseY; i += 3)
      assert.deepEqual(lines.get(i)._data, control._core.buffers.normal.lines.get(i)._data)
    assert.ok(compactRows(compact, 0, b.baseY) > 0)
  }
  for (const term of terms) {
    term.resize(73, 8)
    await write(term, text.slice(0, 1700))
    term.resize(144, 6)
  }
  assert.deepEqual(content(compact), content(control))
})
