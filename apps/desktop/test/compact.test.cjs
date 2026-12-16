// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { Terminal } = require('@xterm/xterm')
const { compactRows } = require('../compact.cjs')
const { lineText } = require('../scrollback.cjs')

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
