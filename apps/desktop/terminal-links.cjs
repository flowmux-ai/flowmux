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
    const last = match.index + text.length - 1
    const firstRow = rows.find(r => r.end > match.index)
    const lastRow = rows.find(r => r.end > last)
    if (firstRow.y > y || lastRow.y < y || !webUrl(text)) continue
    const start = { x: column(firstRow.line, match.index - firstRow.start, false), y: firstRow.y }
    const end = { x: column(lastRow.line, last - lastRow.start, true), y: lastRow.y }
    links.push({ text, range: { start, end }, activate })
  }
  return links
}
module.exports = { terminalLinks }
