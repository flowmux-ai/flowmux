// SPDX-License-Identifier: GPL-3.0-or-later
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
module.exports = { lineText, restore, displayedCodexSession, historyBudget }
