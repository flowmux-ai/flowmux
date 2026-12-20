// SPDX-License-Identifier: GPL-3.0-or-later
// xterm 6 stores [content, foreground, background] as three u32s per cell.
// Preserve widths and combining flags. Never replay text into the parser.
const packed = Symbol('scrollback')
// A tail of identical triples (usually right padding) needs only one content word.
const repeat = 0x80000000
const single = 1 << 22 // xterm 6 Content.WIDTH_SHIFT

const lazy = {
  configurable: true,
  enumerable: true,
  get() {
    const words = this[packed]
    if (typeof words === 'string') {
      const cells = new Uint32Array(words.length * 3)
      for (let i = 0; i < words.length; i++) cells[i * 3] = single | words.charCodeAt(i)
      this._data = cells
      return cells
    }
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

// A fresh row avoids V8's per-row property dictionary when changing
// an existing _data property from a typed array to an accessor.
function store(lines, i, row, words) {
  const copy = Object.create(Object.getPrototypeOf(row))
  for (const key of Object.keys(row)) if (key !== '_data') copy[key] = row[key]
  copy[packed] = words
  Object.defineProperty(copy, '_data', lazy)
  lines.set(i, copy)
  // Release the retired line's private backing store before the next major GC.
  const data = row._data
  if (data.byteLength === data.buffer.byteLength) data.buffer.transfer?.(0)
}

function compactRows(term, start, end) {
  const buffer = term._core?.buffers?.normal
  if (!buffer?.lines?.get || typeof buffer.lines.set !== 'function') return 0
  let saved = 0
  let bytes
  for (let i = start; i < Math.min(end, buffer.ybase); i++) {
    const row = buffer.lines.get(i)
    if (!row || row[packed] || row.length < 48) continue
    const cells = row._data
    if (!(cells instanceof Uint32Array) || cells.length !== row.length * 3) continue
    // Plain Latin-1 output, including null padding, fits in a one-byte string.
    if (row.length <= 4096) {
      if (!bytes || bytes.length !== row.length) bytes = new Uint8Array(row.length)
      let j = 0
      for (; j < cells.length; j += 3) {
        if ((cells[j] & ~255) !== single || cells[j + 1] || cells[j + 2]) break
        bytes[j / 3] = cells[j]
      }
      if (j === cells.length) {
        saved += cells.byteLength - bytes.length
        store(buffer.lines, i, row, String.fromCharCode.apply(null, bytes))
        continue
      }
    }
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
    saved += cells.byteLength - words.byteLength
    store(buffer.lines, i, row, words)
  }
  return saved
}

// xterm scrolls once per new row even when the circular buffer is full.
// Count from the live grid so new output cannot move past a pending scan.
function compactHidden(term) {
  let idle
  let pending = term.buffer.normal.baseY
  const schedule = () => requestIdleCallback(compact, { timeout: 1000 })
  function compact(deadline) {
    const until = performance.now() + 4
    const end = term.buffer.normal.baseY
    let row = Math.max(0, end - pending)
    while (row < end) {
      compactRows(term, row, Math.min(row + 128, end))
      row += 128
      if (performance.now() >= until || (!deadline.didTimeout && deadline.timeRemaining() <= 1)) break
    }
    pending = Math.max(0, end - row)
    idle = pending ? schedule() : null
  }
  if (pending >= 128) idle = schedule()
  const listener = term.onScroll(() => {
    // Reuse memory during a burst instead of retaining the entire burst until idle.
    if (++pending < 128 || idle != null) return
    const end = term.buffer.normal.baseY
    compactRows(term, Math.max(0, end - pending), end)
    pending = 0
  })
  return () => {
    listener.dispose()
    if (idle != null) cancelIdleCallback(idle)
  }
}
module.exports = { compactRows, compactHidden }
