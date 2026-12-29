// SPDX-License-Identifier: GPL-3.0-or-later
// xterm 6 stores [content, foreground, background] as three u32s per cell.
// Keep widths and combining flags losslessly. Never replay text into the parser.
const packed = Symbol('scrollback')
const offset = Symbol('start')
// A tail of identical triples (usually right padding) needs only one content word.
const repeat = 0x80000000
// In ordinary command output the width and flag bits are identical.
// Store four Latin-1 cells per word only when those bits match exactly.
const byteFlag = 0x40000000
const singleWidth = 1 << 22

function unpack(words, cells, start) {
  if (typeof words === 'string') {
    for (let i = 0, j = 0; j < cells.length; i++) {
      cells[j++] = singleWidth | (i < words.length ? words.charCodeAt(i) : 0)
      cells[j++] = 0
      cells[j++] = 0
    }
    return cells
  }
  const limit = start + words[start]
  for (let i = start + 1, pos = 0; i < limit;) {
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
    if (words === undefined) return row
    if (!view) {
      view = Object.create(Object.getPrototypeOf(row))
      view._line = Object.create(Object.getPrototypeOf(source))
    }
    const line = view._line
    if (line.length !== source.length) line._data = new Uint32Array(source.length * 3)
    unpack(words, line._data, source[offset])
    line.length = source.length
    line.isWrapped = source.isWrapped
    line._combined = existingTable(source, '_combined')
    line._extendedAttrs = existingTable(source, '_extendedAttrs')
    return view
  }
}

// Unwrapped single-width rows need only their character bytes for search.
// Preserve explicit spaces, and trim null padding as xterm does.
function searchText(row, read) {
  const words = row?._line?.[packed]
  if (words === undefined) return row.translateToString(true)
  if (typeof words === 'string') return words.replaceAll('\0', ' ')
  const start = row._line[offset]
  if (!(words[start + 1] & byteFlag)) return read(row).translateToString(true)
  let text = ''
  let end = 0
  for (let i = start + 1, limit = start + words[start]; i < limit;) {
    const bound = words[i]
    i += 3
    if (bound & repeat) {
      if (words[i] === singleWidth) break
      return read(row).translateToString(true)
    }
    if (!(bound & byteFlag)) return read(row).translateToString(true)
    const count = (bound & ~byteFlag) / 3 - text.length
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
    const cells = unpack(this[packed], new Uint32Array(this.length * 3), this[offset])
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

// Most lines never need either xterm side table. A recycled line can
// receive a combined glyph or underline before xterm touches _data, so
// materialize each table independently on the first read or assignment.
function existingTable(row, key) {
  return Object.prototype.propertyIsEnumerable.call(row, key) ? row[key] : undefined
}

function table(key) {
  return {
    configurable: true,
    get() {
      this[key] = {}
      return this[key]
    },
    set(value) {
      Object.defineProperty(this, key, { configurable: true, enumerable: true, writable: true, value })
    },
  }
}
const emptyTables = { _combined: table('_combined'), _extendedAttrs: table('_extendedAttrs') }

// A fresh row avoids V8's per-row property dictionary when changing
// an existing _data property from a typed array to an accessor.
function store(lines, i, row, words, start = 0) {
  const copy = Object.create(Object.getPrototypeOf(row))
  for (const key of Object.keys(row)) {
    if (key !== '_data' && key !== '_combined' && key !== '_extendedAttrs') copy[key] = row[key]
  }
  for (const key of ['_combined', '_extendedAttrs']) {
    const data = existingTable(row, key)
    if (data && Object.keys(data).length) copy[key] = data
    else Object.defineProperty(copy, key, emptyTables[key])
  }
  copy[packed] = words
  copy[offset] = start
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
  let bytes, block
  let used = 0
  const limit = Math.min(end, buffer.ybase)
  for (let i = start; i < limit; i++) {
    const row = buffer.lines.get(i)
    if (!row || row[packed] !== undefined || row.length < 48) continue
    const cells = row._data
    if (!(cells instanceof Uint32Array) || cells.length !== row.length * 3) continue
    // The row length restores null padding. Keep explicit spaces and interior nulls.
    if (row.length <= 4096) {
      if (!bytes || bytes.length !== row.length) bytes = new Uint8Array(row.length)
      let j = 0
      for (; j < cells.length; j += 3) {
        if ((cells[j] & ~255) !== singleWidth || cells[j + 1] || cells[j + 2]) break
        bytes[j / 3] = cells[j]
      }
      if (j === cells.length) {
        let end = bytes.length
        while (end && !bytes[end - 1]) end--
        saved += cells.byteLength - end
        store(buffer.lines, i, row, String.fromCharCode.apply(null, bytes.subarray(0, end)))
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
    // A wide glyph in a path should not expand the entire command line.
    // Count both formats first so alternating widths never cost extra runs.
    let raw = tail / 3
    let mixed = 0
    let runLength = 0
    let wasByte = false
    for (let j = 0; j < tail; j += 3) {
      const color = !j || cells[j + 1] !== cells[j - 2] || cells[j + 2] !== cells[j - 1]
      const byte = (cells[j] & ~255) === singleWidth
      if (color) raw += 3
      if (color || byte !== wasByte) {
        mixed += 3
        runLength = 0
      }
      if (!byte || runLength++ % 4 === 0) mixed++
      wasByte = byte
    }
    const split = mixed < raw
    const size = 1 + Math.min(mixed, raw) + (tail < cells.length ? 4 : 0)
    if (size * 2 > cells.length) continue
    // Bound retention on circular trims. A row owns an offset into a small
    // immutable block instead of a typed array and backing store of its own.
    if (!block || used + size > block.length) {
      block = new Uint32Array(Math.max(size, Math.min(2048, size * (limit - i))))
      used = 0
    }
    const words = block
    const startWord = used
    used += size
    words[startWord] = size
    for (let j = 0, k = startWord + 1; j < tail;) {
      const latin = split && (cells[j] & ~255) === singleWidth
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
      } while (
        j < tail && cells[j + 1] === fg && cells[j + 2] === bg &&
        (!split || ((cells[j] & ~255) === singleWidth) === latin)
      )
      if (shift) k++
      words[mark] = latin ? j | byteFlag : j
    }
    if (tail < cells.length) {
      words[used - 4] = cells.length | repeat
      words[used - 3] = cells[tail + 1]
      words[used - 2] = cells[tail + 2]
      words[used - 1] = cells[tail]
    }
    saved += cells.byteLength - size * 4
    store(buffer.lines, i, row, words, startWord)
  }
  return saved
}

// xterm scrolls once per new row even when the circular buffer is full.
// Count from the live grid so new output cannot move past a pending scan.
function compactHistory(term, visible = false) {
  // Leave recent output ready for wheel scrolling. The active terminal must
  // never pack rows during parsing or while the user is looking at history.
  const keep = visible ? 256 : 0
  let idle, quiet
  let pending = term.buffer.normal.baseY
  let previous = pending
  const schedule = () => requestIdleCallback(compact, { timeout: 1000 })
  function compact(deadline) {
    idle = null
    const until = performance.now() + 4
    const { baseY, viewportY } = term.buffer.normal
    if (visible && viewportY !== baseY) return
    // xterm immediately reuses old rows during a burst. Wait for a quiet
    // interval before packing them, but defer at most 12 MiB of cell data.
    if (visible && pending !== previous && Math.min(pending, baseY) * term.cols <= 1024 * 1024) {
      previous = pending
      quiet = setTimeout(() => {
        quiet = null
        idle = schedule()
      }, 200)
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
    previous = pending
    if (row < end) idle = schedule()
  }
  if (pending >= keep + 128) idle = schedule()
  const listener = term.onScroll(() => {
    if (++pending < keep + 128 || idle != null || quiet != null) return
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
    clearTimeout(quiet)
    if (idle != null) cancelIdleCallback(idle)
  }
}
module.exports = { compactRows, compactHistory, rowReader, searchText }
