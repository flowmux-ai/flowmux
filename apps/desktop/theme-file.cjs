// SPDX-License-Identifier: GPL-3.0-or-later
// Read the same Ghostty fields as flowmux_config::ghostty. Only supported
// colours are forwarded to xterm; unknown settings stay in the source file.
const fs = require('node:fs')
const names =
  'black red green yellow blue magenta cyan white brightBlack brightRed brightGreen brightYellow brightBlue brightMagenta brightCyan brightWhite'.split(
    ' ',
  )
const fields = {
  background: 'background',
  foreground: 'foreground',
  'cursor-color': 'cursor',
  'selection-background': 'selectionBackground',
  'selection-foreground': 'selectionForeground',
}
function parseTheme(text) {
  const result = { colors: {} }
  for (const line of text.split(/\r?\n/)) {
    const item = /^\s*([a-z-]+)\s*=\s*(.*)$/.exec(line)
    if (!item) continue
    const [, key, raw] = item
    const value = raw.replace(/\s+#.*$/, '').trim()
    if (key === 'font-family' && value) result.font_family = value
    if (key === 'font-size' && Number(value) >= 4 && Number(value) <= 96)
      result.font_size = Number(value)
    if (key === 'palette') {
      const entry = /^(\d+)\s*(?:=|\s)\s*(#[0-9a-f]{6})(?:\s+#.*)?$/i.exec(raw.trim())
      if (entry && +entry[1] < 16) result.colors[names[+entry[1]]] = entry[2]
    } else if (/^#[0-9a-f]{6}$/i.test(value)) {
      if (Object.hasOwn(fields, key)) result.colors[fields[key]] = value
      if (key === 'chat-background') result.chat_background = value
    }
  }
  return result
}

function readTheme(file) {
  try {
    const stat = fs.statSync(file)
    if (stat.isFile() && stat.size <= 1024 * 1024) return parseTheme(fs.readFileSync(file, 'utf8'))
  } catch (e) {
    if (e.code !== 'ENOENT') console.warn('Cannot read Flowmux theme', e.message)
  }
}
module.exports = { names, parseTheme, readTheme }
