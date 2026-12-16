// SPDX-License-Identifier: GPL-3.0-or-later
// xterm 6 stores [content, foreground, background] as three u32s per cell.
// Keep every content word (including widths and combining flags), sharing
// only consecutive color/attribute pairs. Never replay text into the parser.
const packed = Symbol('scrollback')
// A tail of identical triples (usually right padding) needs only one content word.
const repeat = 0x80000000

const lazy = {
  configurable: true,
  enumerable: true,
  get() {
    const words = this[packed]
    const cells = new Uint32Array(words[0])
    for (let i = 1, pos = 0; i < words.length;) {
      const bound = words[i++]
      const end = bound & ~repeat
      const fg = words[i++]
      const bg = words[i++]
      while (pos < end) {
        cells[pos++] = bound & repeat ? words[i] : words[i++]
        cells[pos++] = fg
        cells[pos++] = bg
      }
      if (bound & repeat) i++
    }
    this._data = cells
    return cells
  },
  // xterm may overwrite a recycled line directly, without reading it first.
  set(value) {
    Object.defineProperty(this, '_data', {
      configurable: true,
      enumerable: true,
      writable: true,
      value,
    })
    this[packed] = undefined
  },
}

function compactRows(term, start, end) {
  const buffer = term._core?.buffers?.normal
  if (!buffer?.lines?.get) return 0
  let saved = 0
  for (let i = start; i < Math.min(end, buffer.ybase); i++) {
    const row = buffer.lines.get(i)
    if (!row || row[packed] || row.length < 48) continue
    const cells = row._data
    if (!(cells instanceof Uint32Array) || cells.length !== row.length * 3) continue
    let tail = cells.length - 3
    while (
      tail > 0 &&
      cells[tail] === cells[tail - 3] &&
      cells[tail + 1] === cells[tail - 2] &&
      cells[tail + 2] === cells[tail - 1]
    )
      tail -= 3
    if (cells.length - tail < 15) tail = cells.length
    let runs = tail ? 1 : 0
    for (let j = 3; j < tail; j += 3)
      if (cells[j + 1] !== cells[j - 2] || cells[j + 2] !== cells[j - 1]) runs++
    const size = 1 + tail / 3 + 3 * runs + (tail < cells.length ? 4 : 0)
    if (size * 2 > cells.length) continue
    const words = new Uint32Array(size)
    words[0] = cells.length
    for (let j = 0, k = 1; j < tail;) {
      const mark = k++
      const fg = (words[k++] = cells[j + 1])
      const bg = (words[k++] = cells[j + 2])
      do {
        words[k++] = cells[j]
        j += 3
      } while (j < tail && cells[j + 1] === fg && cells[j + 2] === bg)
      words[mark] = j
    }
    if (tail < cells.length) {
      words[size - 4] = cells.length | repeat
      words[size - 3] = cells[tail + 1]
      words[size - 2] = cells[tail + 2]
      words[size - 1] = cells[tail]
    }
    row[packed] = words
    Object.defineProperty(row, '_data', lazy)
    saved += cells.byteLength - words.byteLength
  }
  return saved
}
module.exports = { compactRows }
