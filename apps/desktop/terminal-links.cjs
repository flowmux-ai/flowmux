// SPDX-License-Identifier: GPL-3.0-or-later
const { webUrl } = require('./github-links.cjs')

// A URL may contain balanced parentheses, as Wikipedia titles do. A closing one
// without its opening belongs to the surrounding text.
const part = String.raw`[^\s"'(){}<>|\\` + '`]'
const urls = new RegExp(String.raw`https?:\/\/(?:${part}|\((?:${part}|\(${part}*\))*\))+`, 'gi')
// The last URL of a row, which may still have a parenthesis open.
const unfinished = new RegExp(String.raw`https?:\/\/(?:${part}|\((?:${part}|\(${part}*\))*\)|\()+$`, 'i')

// Some TUIs print explicit newlines instead of letting xterm wrap. Require
// evidence of a continuation, and never extend a host with a new line of text.
function continues(left, right, previous) {
  const url = left.match(unfinished)?.[0]
  if (!url || /[.,;!]$/.test(url) || /^(?:[a-z][\w+.-]*:|\/\/)/i.test(right)) return false
  if (/^[a-z_]\w*=/i.test(right) && !/[?&]$/.test(url)) return false
  if (/\s+[$#>]($|\s)/.test(right)) return false
  if (/^[/?#]\S/.test(right)) return true
  if (!/^https?:\/\/[^/?#]+[/?#]/i.test(url)) return false
  if (/^[\p{L}\p{N}._~-]*[/?#%&=]\S/u.test(right)) return true
  if (!/^[\p{L}\p{N}._~-]+[),.!]?$/u.test(right)) return false
  return /[/?#&=%_-]$/.test(url) || !!previous.getCell(previous.length - 1).getChars() ||
    (url.length >= 60 && right.length >= 8)
}

// Match offsets count UTF-16 code units. xterm counts cells, including wide glyphs.
function column(line, offset, end) {
  for (let x = 0; x < line.length;) {
    const cell = line.getCell(x)
    const width = cell.getWidth() || 1
    offset -= cell.getChars().length || 1
    if (offset < 0) return x + (end ? width : 1)
    x += width
  }
  return line.length
}

// The cells of `length` characters at `index`, unless they are all outside row y.
function cells(rows, index, length, y) {
  const last = index + length - 1
  const firstRow = rows.find(r => r.end > index)
  const lastRow = rows.find(r => r.end > last)
  if (firstRow.y > y || lastRow.y < y) return
  return {
    start: { x: column(firstRow.line, index - firstRow.start, false), y: firstRow.y },
    end: { x: column(lastRow.line, last - lastRow.start, true), y: lastRow.y },
  }
}

function terminalLinks(buffer, y, activate) {
  const rows = []
  for (const direction of [-1, 1]) {
    let remaining = 8192 // Match the main process's webUrl limit in either direction.
    for (let n = direction < 0 ? y - 1 : y; n >= 0 && n < buffer.length && remaining > 0; n += direction) {
      const line = buffer.getLine(n)
      const text = line?.translateToString(true)
      if (!text?.trim()) break
      rows.push({ line, text, y: n + 1 })
      remaining -= text.trimStart().length
      if (/\s/.test(text.trimStart())) break
    }
    if (direction < 0) rows.reverse()
  }
  let content = '', previous
  for (const row of rows) {
    let part = row.text
    if (!row.line.isWrapped && content) {
      if (continues(content, part.trimStart(), previous)) part = part.trimStart()
      else content += '\n'
    }
    row.start = content.length - (row.text.length - part.length)
    content += part
    row.end = content.length
    previous = row.line
  }
  const links = []
  for (const match of content.matchAll(urls)) {
    let text = match[0].replace(/[:,.!?;]+$/, '')
    if (text.endsWith(']') && text.lastIndexOf('[') <= text.lastIndexOf(']', text.length - 2))
      text = text.slice(0, -1)
    const range = cells(rows, match.index, text.length, y)
    if (range && webUrl(text)) links.push({ text, range, activate })
  }
  return links
}

// GTK's file names: parentheses belong to a name only if more of it follows.
const letter = String.raw`[^\s<>"'():[\]{},;!?` + '`]'
const inner = String.raw`[^\s<>"'():` + '`]'
const files = new RegExp(
  String.raw`(?<![^\s<>"'(` + '`' + String.raw`])(?:[a-z]:(?=[\\/]))?` +
    String.raw`(?:${letter}|\((?:${inner}|\(${inner}*\))*\)(?=${letter}|[(]))+(?::\d+){0,2}`,
  'gi',
)
// Words of the wrapped line at row y that could be file names. The main process
// finds out which of them exist.
function terminalPaths(buffer, y) {
  const wraps = (n) => buffer.getLine(n)?.isWrapped
  let first = y - 1
  while (wraps(first) && y - first < 64) first--
  const rows = []
  let content = ''
  for (let n = first; n < y + 64 && (n === first || wraps(n)); n++) {
    const line = buffer.getLine(n)
    if (!line) break
    let text = line.translateToString(!wraps(n + 1))
    // xterm leaves an empty cell when a wide glyph cannot fit in the last column.
    if (wraps(n + 1) && !line.getCell(line.length - 1).getChars() && buffer.getLine(n + 1).getCell(0).getWidth() === 2)
      text = text.slice(0, -1)
    rows.push({ line, y: n + 1, start: content.length, end: (content += text).length })
  }
  const paths = []
  const add = (name, index) => {
    const text = name.replace(/\.+$/, '')
    const range = text && cells(rows, index, text.length, y)
    if (range) paths.push({ text, range })
  }
  for (const { 0: name, index } of content.matchAll(files)) {
    add(name, index)
    // Prose can wrap a name and continue without a space, as in (README.md)를.
    const wrapped = name.match(/^\(((?:[^()]|\([^()]*\))+)\)/)?.[1]
    if (wrapped) add(wrapped, index + 1)
  }
  return paths
}
module.exports = { terminalLinks, terminalPaths }
