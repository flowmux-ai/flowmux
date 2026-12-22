// SPDX-License-Identifier: GPL-3.0-or-later
const { rowReader, searchText } = require('./compact.cjs')
// Encode only the visual attributes of normal-buffer cells. Never replay OSC,
// input requests, hyperlinks, cursor movement or arbitrary terminal output.
function lineText(line, cols, cell) {
  let text = '',
    last = ''
  for (let col = 0; col < cols; col++) {
    const c = line.getCell(col, cell)
    if (!c || c.getWidth() === 0) continue
    let style = ''
    const fg = c.getFgColor(),
      bg = c.getBgColor()
    if (c.isFgPalette()) style += ';38;5;' + fg
    else if (c.isFgRGB())
      style += ';38;2;' + (fg >> 16) + ';' + ((fg >> 8) & 255) + ';' + (fg & 255)
    if (c.isBgPalette()) style += ';48;5;' + bg
    else if (c.isBgRGB())
      style += ';48;2;' + (bg >> 16) + ';' + ((bg >> 8) & 255) + ';' + (bg & 255)
    if (c.isBold()) style += ';1'
    if (c.isItalic()) style += ';3'
    if (c.isUnderline()) style += ';4'
    if (c.isBlink()) style += ';5'
    if (c.isStrikethrough()) style += ';9'
    if (c.isOverline()) style += ';53'
    if (c.isInverse()) style += ';7'
    if (c.isInvisible()) style += ';8'
    if (style !== last) {
      text += '\x1b[0' + style + 'm'
      last = style
    }
    text += c.getChars() || ' '
  }
  return text.trimEnd() + (last ? '\x1b[0m' : '')
}
function restore(value) {
  // Old profiles have plain strings. Only a new snapshot can contain SGR.
  const sgr = value?.version === 2 && typeof value.text === 'string'
  const text = sgr ? value.text : typeof value === 'string' ? value : ''
  return text.replace(
    /\x1b\[0(?:;(?:4:[2-5]|\d{1,3})){0,24}m|[\u0000-\u0009\u000b\u000c\u000e-\u001f\u007f-\u009f]/g,
    (s) => (sgr && s.length > 1 ? s : ''),
  )
}
// Match the visible Codex /status card, including a clipped card in a short
// pane. A standalone session field or two different cards are ambiguous.
function displayedCodexSession(screen) {
  let model = false,
    fields = false,
    found
  for (const row of screen.split('\n')) {
    const line = row
      .trim()
      .replace(/^│+|│+$/g, '')
      .trim()
    const split = line.indexOf(':')
    if (split < 0) {
      model = fields = false
      continue
    }
    const field = line.slice(0, split)
    if (field === 'Model') {
      model = true
      fields = false
    } else if (field === 'Directory') fields = model
    else if (field === 'Collaboration mode') fields = true
    else if (fields && field === 'Session') {
      const id = line
        .slice(split + 1)
        .trim()
        .toLowerCase()
      if (!/^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(id) || (found && found !== id))
        return
      found = id
    }
  }
  return found
}
// Reserve a share of the 8 MiB profile for every remaining terminal.
// Short histories leave their unused bytes for subsequent tabs.
function historyBudget(count) {
  let remaining = 8 * 1024 * 1024 - 128 * count
  return function allocate(used) {
    remaining -= used
    return Math.min(256 * 1024, Math.floor(remaining / count--))
  }
}
// The next shell draws its own prompt. Saving an idle one adds a line per restart.
// ponytail: known prompt endings only, and one row. A two-line prompt keeps its first row.
function rowsBeforePrompt(buffer, read) {
  const row = buffer.baseY + buffer.cursorY
  const line = read(buffer.getLine(row))
  if (!line || line.isWrapped || line.translateToString(true, buffer.cursorX).trim()) return buffer.length
  if (!/(?:[$#%❯] |> ?)$/.test(line.translateToString(false, 0, buffer.cursorX))) return buffer.length
  for (let i = row + 1; i < buffer.length; i++)
    if (read(buffer.getLine(i)).translateToString(true).trim()) return buffer.length
  return row
}
const encoder = new TextEncoder()
const encodedSize = (text) => encoder.encode(JSON.stringify(text)).length - 2
const marker = '[Earlier terminal output was trimmed]'

// Read backwards so a long-lived terminal only visits the rows that fit.
// Count the on-disk JSON bytes, including escaped SGR, quotes and newlines.
function historyTail(count, lineAt, limit, separator = '\r\n') {
  const rows = []
  const newline = separator.length * 2
  const budget = limit - marker.length - newline - 2
  let used = 0
  for (let i = count - 1; i >= 0; --i) {
    const line = lineAt(i)
    const bytes = encodedSize(line) + (rows.length ? newline : 0)
    if (used + bytes <= budget) {
      rows.push(line)
      used += bytes
      continue
    }
    // A single imported line (possibly followed by blank lines) may
    // exceed the entire allocation. Keep its suffix on a character boundary.
    if (!rows.some(Boolean)) {
      let low = Math.max(0, line.length - budget),
        high = line.length
      while (low < high) {
        const mid = Math.floor((low + high) / 2)
        if (encodedSize(line.slice(mid)) <= budget) high = mid
        else low = mid + 1
      }
      if (/[\uDC00-\uDFFF]/.test(line[low])) low++
      // restore() has already restricted escapes to complete SGR sequences.
      const escape = line.lastIndexOf('\x1b', low - 1)
      if (escape >= 0 && escape < low && line.indexOf('m', escape) >= low)
        low = line.indexOf('m', escape) + 1
      rows.length = 0
      rows.push(line.slice(low))
    }
    rows.push(marker)
    const text = rows.reverse().join(separator)
    return { text, size: encodedSize(text), trimmed: true }
  }
  return { text: rows.reverse().join(separator), size: used, trimmed: false }
}
// Output search walks newest to oldest. Carry a reverse KMP match across
// soft wraps, so a long pasted query never rescans each continuation row
// for every potential start. Keep only the prefix table between time slices.
function outputScanner(needle, matchCase) {
  const read = rowReader()
  const last = needle.length - 1
  const prefix = new Uint32Array(needle.length)
  const advance = (n, ch) => {
    while (n > 0 && needle[last - n] !== ch) n = prefix[n - 1]
    return n + Number(needle[last - n] === ch)
  }
  for (let i = 1; i <= last; i++) prefix[i] = advance(prefix[i - 1], needle[last - i])
  let next, carry = 0
  return (buffer, line) => {
    const row = buffer.getLine(line)
    if (!row) return false
    const following = line + 1 === next ? buffer.getLine(next) : undefined
    if (!following?.isWrapped) carry = 0
    next = line
    const text = outputRow(row, following, read)
    const value = matchCase ? text : text.toLowerCase()
    if (!row.isWrapped && !carry) return value.includes(needle)
    let found = false
    for (let i = value.length - 1; i >= 0; i--) {
      carry = advance(carry, value[i])
      if (carry === needle.length) {
        found = true
        carry = prefix[last]
      }
    }
    return found
  }
}

function outputRow(row, next, read) {
  if (!next?.isWrapped) return searchText(row, read)
  // xterm leaves a null cell when a wide glyph cannot fit in the last column.
  const wide = read(next).getCell(0)?.getWidth() === 2
  const current = read(row)
  const last = wide && current.getCell(current.length - 1)
  const gap = last && last.getCode() === 0 && last.getWidth() === 1
  return current.translateToString(false, 0, current.length - (gap ? 1 : 0))
}
// Match a physical row plus only the continuation needed to finish the
// query. Never join hard newlines or retain an entire wrapped transcript.
function outputMatch(buffer, line, needle, matchCase) {
  const row = buffer.getLine(line)
  if (!row) return
  let end = line
  const read = rowReader()
  let text = outputRow(row, buffer.getLine(line + 1), read)
  const fold = (s) => (matchCase ? s : s.toLowerCase())
  let candidate = fold(text)
  if (candidate.includes(needle)) return { text, end }
  const startLength = candidate.length
  if (!candidate.includes(needle[0], Math.max(0, startLength - needle.length + 1))) return
  while (candidate.length < startLength + needle.length - 1) {
    const next = buffer.getLine(end + 1)
    if (!next?.isWrapped) break
    end++
    const more = outputRow(next, buffer.getLine(end + 1), read)
    text += more
    candidate += fold(more)
    const at = candidate.indexOf(needle)
    if (at !== -1) return at < startLength ? { text, end } : undefined
  }
}
module.exports = { lineText, restore, displayedCodexSession, historyBudget, historyTail, rowsBeforePrompt, outputMatch, outputScanner }
