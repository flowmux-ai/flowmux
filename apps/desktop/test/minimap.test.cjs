// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { Terminal } = require('@xterm/xterm')
const { compactRows } = require('../compact.cjs')
const { minimap, raster, windowTop } = require('../minimap.cjs')
const { restore, lineText } = require('../scrollback.cjs')
const theme = new Proxy(
  { foreground: '#dddddd', red: '#ee1100' },
  { get: (t, k) => t[k] || '#101010' },
)

test('preview follows the viewport and retains one row per terminal row', () => {
  const buffer = { length: 5040, viewportY: 5000 }
  assert.equal(windowTop(buffer, 700, 40, 0, true), 4340)
  assert.equal(windowTop(buffer, 700, 40, 25, false), 4315)
  assert.equal(windowTop(buffer, 700, 40, 25, true), 4340)
  buffer.viewportY = 3900
  assert.equal(windowTop(buffer, 700, 40, 25, true), 3900)
  assert.equal(windowTop(buffer, 700, 40, 5000, false), 0)
  assert.equal(windowTop({ length: 40, viewportY: 0 }, 700, 40, 5000, true), 0)
})

test('painting the same minimap after a tab switch preserves pixels and compact rows', async (t) => {
  const term = new Terminal({ cols: 80, rows: 5 })
  t.after(() => term.dispose())
  const text = 'abc\x1b[31mÉ\x1b[0m\r\n한글\x1b[48;2;56;115;76m  \x1b[0m\r\n'
  await new Promise((done) => term.write(text.repeat(12), done))
  const image = { width: 80, height: 20, data: new Uint8ClampedArray(80 * 20 * 4) }
  raster(image, term.buffer.normal, 0, term.cols, theme)
  const before = image.data.slice()
  assert.ok(compactRows(term, 0, 20) > 0)
  raster(image, term.buffer.normal, 0, term.cols, theme)
  assert.deepEqual(image.data, before)
  assert.equal(compactRows(term, 0, 20), 0)
})

test('actual terminal cells preserve gaps, ANSI, 256-color, wide text and explicit backgrounds', async (t) => {
  const term = new Terminal({ cols: 16, rows: 5 })
  t.after(() => term.dispose())
  const write = (data) => new Promise((resolve) => term.write(data, resolve))
  await write('A \x1b[31mB\x1b[38;5;201m한\x1b[48;2;56;115;76m  \x1b[0m\r\n')
  const data = new Uint8ClampedArray(16 * 5 * 4)
  const b = term.buffer.normal
  const paint = () => raster({ width: 16, height: 5, data }, b, 0, 16, theme)
  paint()
  const pixel = (x) => Array.from(data.slice(x * 4, x * 4 + 4))
  assert.deepEqual(pixel(0), [221, 221, 221, 255])
  assert.deepEqual(pixel(1), [0, 0, 0, 0])
  assert.deepEqual(pixel(2), [238, 17, 0, 255])
  assert.deepEqual(pixel(3), [255, 0, 255, 255])
  assert.deepEqual(pixel(4), pixel(3))
  assert.deepEqual(pixel(5), [56, 115, 76, 255])
  await write('\x1b[2J')
  paint()
  assert.equal(data.some(Boolean), false)
})

test('VTE decorations survive desktop snapshots without restoring arbitrary controls', async (t) => {
  const term = new Terminal({ cols: 40, rows: 5 })
  t.after(() => term.dispose())
  const write = (data) => new Promise((resolve) => term.write(data, resolve))
  const value = restore({
    version: 2,
    text: '\x1b[0;1;3;4:3;5;9;53;38;2;10;20;30;48;2;40;50;60;58;2;1;2;3mABC\x1b[0m\x1b]9;test\x07',
  })
  assert.ok(!value.includes('\x1b]'))
  await write(value)
  const b = term.buffer.normal
  const text = lineText(b.getLine(0), 40, b.getNullCell())
  await write('\r\n' + restore({ version: 2, text }))
  const cell = b.getLine(1).getCell(0)
  assert.equal(cell.getFgColor(), 0x0a141e)
  assert.equal(cell.getBgColor(), 0x28323c)
  assert.ok(
    cell.isBold() &&
      cell.isItalic() &&
      cell.isUnderline() &&
      cell.isStrikethrough() &&
      cell.isBlink() &&
      cell.isOverline(),
  )
})

test('The preview hides over full-screen programs and returns with the main screen', async (t) => {
  const term = new Terminal({ cols: 16, rows: 5, allowProposedApi: true, theme })
  const write = (data) => new Promise((resolve) => term.write(data, resolve))
  const ctx = {
    createImageData: (width, height) => ({ width, height, data: new Uint8ClampedArray(width * height * 4) }),
    putImageData() {},
    fillRect() {},
  }
  const canvas = { clientWidth: 40, style: {}, getContext: () => ctx }
  const host = { clientHeight: 100, ownerDocument: { defaultView: { devicePixelRatio: 1 } } }
  let enabled = true
  const map = minimap(term, host, canvas, () => enabled)
  t.after(() => {
    map.dispose()
    term.dispose()
  })
  const painted = () => new Promise((resolve) => setTimeout(resolve, 260))
  await write('shell\r\n')
  await painted()
  assert.equal(canvas.hidden, false)
  await write('\x1b[?1049h')
  await painted()
  assert.equal(canvas.hidden, true)
  await write('\x1b[?1049l')
  await painted()
  assert.equal(canvas.hidden, false)
  enabled = false
  map.refresh()
  await painted()
  assert.equal(canvas.hidden, true)
})

test('progress updates reuse historical pixels and circular scrolls invalidate them', async (t) => {
  const term = new Terminal({ cols: 80, rows: 5, scrollback: 100, theme })
  const write = (data) => new Promise((done) => term.write(data, done))
  let painted
  const ctx = {
    createImageData: (width, height) => ({ width, height, data: new Uint8ClampedArray(width * height * 4) }),
    putImageData(image) { painted = image.data.slice() },
    fillRect() {},
  }
  const canvas = { clientWidth: 80, style: {}, getContext: () => ctx }
  const host = { clientHeight: 90, ownerDocument: { defaultView: { devicePixelRatio: 1 } } }
  const b = term.buffer.normal
  const original = b.getLine.bind(b)
  let reads = 0
  b.getLine = (i) => { reads++; return original(i) }
  const map = minimap(term, host, canvas, () => true)
  t.after(() => {
    map.dispose()
    term.dispose()
  })
  for (const [text, count] of [['a\r\n'.repeat(110), 90], ['\r\x1b[32mprogress', 5], ['\r\n', 90]]) {
    reads = 0
    await write(text)
    await new Promise((resolve) => setTimeout(resolve, 270))
    assert.equal(reads, count)
    const image = ctx.createImageData(80, 90)
    raster(image, b, 15, term.cols, term.options.theme)
    assert.deepEqual(painted, image.data)
  }
})
