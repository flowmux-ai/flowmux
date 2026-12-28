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
  // Keep quoted names together, including spaces across a soft wrap.
  /("[^"]+"|'[^']+'|`[^`]+`)/.source + '|' +
    String.raw`(?<![^\s<>"'(` + '`' + String.raw`])(?:[a-z]:(?=[\\/]))?` +
    String.raw`(?:${letter}|\((?:${inner}|\(${inner}*\))*\)(?=${letter}|[(]))+(?::\d+){0,2}`,
  'gi',
)
function terminalPaths(buffer, y) {
  const wraps = (n) => buffer.getLine(n)?.isWrapped
  let first = y - 1
  while (first > 0 && wraps(first) && y - first < 64) first--
  const rows = []
  let content = ''
  for (let n = first; n < y + 64 && (n === first || wraps(n)); n++) {
    const line = buffer.getLine(n)
    if (!line) break
    const wrapped = wraps(n + 1)
    let text = line.translateToString(!wrapped)
    // Drop a wide glyph's padding cell, but keep the second cell of a glyph that fit.
    if (wrapped && text.endsWith(' ') && !line.getCell(line.length - 1).getChars() &&
        buffer.getLine(n + 1).getCell(0).getWidth() === 2)
      text = text.slice(0, -1)
    rows.push({ line, y: n + 1, start: content.length, end: (content += text).length })
  }
  const paths = []
  const start = content.length - content.trimStart().length
  const end = content.trimEnd().length
  for (const { 0: name, 1: quoted, index } of content.matchAll(files)) {
    if (name.length > 8192) continue
    const text = quoted ? name.slice(1, -1) : name.replace(/\.+$/, '')
    if (!text) continue
    const range = cells(rows, index + (quoted ? 1 : 0), text.length, y)
    if (!range) continue
    const path = { text, range }
    if (!quoted && index === start) path.first = true
    if (!quoted && index + name.length === end) {
      path.fragment = name
      // In "main.\nrs" the period belongs to the link, unlike trailing punctuation.
      if (name !== text) path.fragmentRange = cells(rows, index, name.length, y)
    }
    // Prose can wrap a name and continue without a space, as in (README.md)를.
    const wrapped = name.match(/^\(((?:[^()]|\([^()]*\))+)\)/)?.[1]
    if (wrapped) {
      const inner = cells(rows, index + 1, wrapped.length, y)
      if (inner) path.inner = { text: wrapped, range: inner }
    }
    paths.push(path)
  }
  return paths
}

// Only join tokens at the edges of consecutive TUI lines. Don't cross a
// prompt, a diagnostic location or two complete names in a file listing.
function canJoin(left, right) {
  if (!left?.fragment || !right?.first) return false
  if (/^[#$>|=]|^--$|=$|:\d+$/.test(left.fragment)) return false
  if (/^(?:[#$>|=]|--$|[a-z]:|~[\\/]|[\\/]{2}|\.\.?[\\/])/i.test(right.text)) return false
  return !(/[^\\/]\.\w+$/.test(left.fragment) && /[.\\/]/.test(right.text))
}

// Five logical lines give at most 15 possible spans containing the pointer.
// Try the full path before a basename that may also exist in the shell's cwd.
function pathCandidates(buffer, path) {
  const parts = [path]
  while (parts.length < 5 && parts[0].first && parts[0].range.start.y > 1) {
    const prev = terminalPaths(buffer, parts[0].range.start.y - 1).at(-1)
    if (!canJoin(prev, parts[0])) break
    parts.unshift(prev)
  }
  const at = parts.length - 1
  while (parts.length < at + 5 && parts.at(-1).fragment && parts.at(-1).range.end.y < buffer.length) {
    const last = parts.at(-1)
    const next = terminalPaths(buffer, last.range.end.y + 1)[0]
    if (!canJoin(last, next)) break
    parts.push(next)
  }
  const choices = []
  for (let size = Math.min(parts.length, 5); size > 1; size--) {
    for (let i = Math.max(0, at - size + 1); i <= at && i + size <= parts.length; i++) {
      const span = parts.slice(i, i + size)
      const last = span.at(-1)
      const text = span.slice(0, -1).map(p => p.fragment).join('') + last.text
      if (text.length > 8192 || !/[.\\/]/.test(text) || /[\\/]$/.test(text)) continue
      const range = { start: span[0].range.start, end: last.range.end }
      const segments = span.map(p => p === last ? p.range : p.fragmentRange || p.range)
      choices.push({ text, range, segments })
    }
  }
  choices.push(path)
  if (path.inner) choices.push(path.inner)
  return choices
}

module.exports = { terminalLinks, terminalPaths, pathCandidates }
