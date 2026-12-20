// SPDX-License-Identifier: GPL-3.0-or-later
// xterm 6 stores [content, foreground, background] as three u32s per cell.
// Keep widths and combining flags losslessly. Never replay text into the parser.
const packed = Symbol('scrollback')
// A tail of identical triples (usually right padding) needs only one content word.
const repeat = 0x80000000
// In ordinary command output the width and flag bits are identical.
// Store four Latin-1 cells per word only when those bits match exactly.
const byteFlag = 0x40000000
const singleWidth = 1 << 22

function unpack(words, cells) {
  if (typeof words === 'string') {
    for (let i = 0, j = 0; i < words.length; i++) {
      cells[j++] = singleWidth | words.charCodeAt(i)
      cells[j++] = 0
      cells[j++] = 0
    }
    return cells
  }
  for (let i = 1, pos = 0; i < words.length;) {
    const bound = words[i++]
    const end = bound & ~(repeat | byteFlag)
    const fg = words[i++]
    const bg = words[i++]
    let shift = 0
    while (pos < end) {
      if (bound & byteFlag) {
        cells[pos++] = singleWidth | ((words[i] >>> shift) & 255)
        shift += 8
        if (shift === 32) {
          i++
          shift = 0
        }
      } else cells[pos++] = bound & repeat ? words[i] : words[i++]
      cells[pos++] = fg
      cells[pos++] = bg
    }
    if (bound & repeat || shift) i++
  }
  return cells
}

// A search or snapshot must not permanently inflate every hidden terminal.
// Reuse a single scratch line per scan and let xterm itself translate cells,
// including combined glyphs and extended attributes. Consume before next read.
function rowReader() {
  let view
  return (row) => {
    const source = row?._line
    const words = source?.[packed]
    if (!words) return row
    if (!view) {
      view = Object.create(Object.getPrototypeOf(row))
      view._line = Object.create(Object.getPrototypeOf(source))
    }
    const line = view._line
    if (line.length !== source.length) line._data = new Uint32Array(source.length * 3)
    unpack(words, line._data)
    line.length = source.length
    line.isWrapped = source.isWrapped
    line._combined = source._combined
    line._extendedAttrs = source._extendedAttrs
    return view
  }
}

// Unwrapped single-width rows need only their character bytes for search.
// Preserve explicit spaces, and trim null padding as xterm does.
function searchText(row, read) {
  const words = row?._line?.[packed]
  if (!words) return row.translateToString(true)
  if (typeof words === 'string') {
    let end = words.length
    while (end && !words.charCodeAt(end - 1)) end--
    return words.slice(0, end).replaceAll('\0', ' ')
  }
  if (!(words[1] & byteFlag)) return read(row).translateToString(true)
  let text = ''
  let end = 0
  for (let i = 1; i < words.length;) {
    const bound = words[i]
    i += 3
    if (bound & repeat) {
      if (words[i] === singleWidth) break
      return read(row).translateToString(true)
    }
    const limit = (bound & ~byteFlag) / 3
    const count = limit - text.length
    for (let j = 0; j < count; j++) {
      const code = (words[i + (j >>> 2)] >>> (8 * (j & 3))) & 255
      text += String.fromCharCode(code || 32)
      if (code) end = text.length
    }
    i += Math.ceil(count / 4)
  }
  return text.slice(0, end)
}

const lazy = {
  configurable: true,
  enumerable: true,
  get() {
    const cells = unpack(this[packed], new Uint32Array(this.length * 3))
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
        if ((cells[j] & ~255) !== singleWidth || cells[j + 1] || cells[j + 2]) break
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
    let runs = 0
    let byteWords = 0
    let runLength = 0
    let latin = true
    for (let j = 0; j < tail; j += 3) {
      if (!j || cells[j + 1] !== cells[j - 2] || cells[j + 2] !== cells[j - 1]) {
        runs++
        runLength = 0
      }
      if ((cells[j] & ~255) !== singleWidth) latin = false
      if (runLength++ % 4 === 0) byteWords++
    }
    const size = 1 + (latin ? byteWords : tail / 3) + 3 * runs + (tail < cells.length ? 4 : 0)
    if (size * 2 > cells.length) continue
    const words = new Uint32Array(size)
    words[0] = cells.length
    for (let j = 0, k = 1; j < tail;) {
      const mark = k++
      const fg = (words[k++] = cells[j + 1])
      const bg = (words[k++] = cells[j + 2])
      let shift = 0
      do {
        if (latin) {
          words[k] |= (cells[j] & 255) << shift
          shift += 8
          if (shift === 32) {
            k++
            shift = 0
          }
        } else words[k++] = cells[j]
        j += 3
      } while (j < tail && cells[j + 1] === fg && cells[j + 2] === bg)
      if (shift) k++
      words[mark] = latin ? j | byteFlag : j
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
function compactHistory(term, visible = false) {
  // Leave recent output ready for wheel scrolling. The active terminal must
  // never pack rows during parsing or while the user is looking at history.
  const keep = visible ? 256 : 0
  let idle
  let pending = term.buffer.normal.baseY
  const schedule = () => requestIdleCallback(compact, { timeout: 1000 })
  function compact(deadline) {
    const until = performance.now() + 4
    const { baseY, viewportY } = term.buffer.normal
    if (visible && viewportY !== baseY) {
      idle = null
      return
    }
    const end = baseY - keep
    let row = Math.max(0, baseY - pending)
    while (row < end) {
      compactRows(term, row, Math.min(row + 128, end))
      row = Math.min(row + 128, end)
      if (performance.now() >= until || (!deadline.didTimeout && deadline.timeRemaining() <= 1)) break
    }
    pending = baseY - row
    idle = row < end ? schedule() : null
  }
  if (pending >= keep + 128) idle = schedule()
  const listener = term.onScroll(() => {
    if (++pending < keep + 128 || idle != null) return
    if (visible) {
      const { baseY, viewportY } = term.buffer.normal
      if (viewportY === baseY) idle = schedule()
      return
    }
    // Hidden tabs can reuse memory during a burst without waiting for idle.
    const end = term.buffer.normal.baseY
    compactRows(term, Math.max(0, end - pending), end)
    pending = 0
  })
  return () => {
    listener.dispose()
    if (idle != null) cancelIdleCallback(idle)
  }
}
module.exports = { compactRows, compactHistory, rowReader, searchText }
