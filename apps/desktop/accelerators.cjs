// SPDX-License-Identifier: GPL-3.0-or-later
// Translate the accelerator names used by options.json to DOM KeyboardEvent keys.
const symbols = {
  space: ' ',
  comma: ',',
  period: '.',
  slash: '/',
  backslash: '\\',
  semicolon: ';',
  apostrophe: "'",
  grave: '`',
  minus: '-',
  equal: '=',
  bracketleft: '[',
  bracketright: ']',
  plus: '+',
  colon: ':',
  less: '<',
  greater: '>',
  question: '?',
  quotedbl: '"',
  asciitilde: '~',
  underscore: '_',
  braceleft: '{',
  braceright: '}',
  bar: '|',
  exclam: '!',
  at: '@',
  numbersign: '#',
  dollar: '$',
  percent: '%',
  asciicircum: '^',
  ampersand: '&',
  asterisk: '*',
  parenleft: '(',
  parenright: ')',
}
const named = {
  Left: 'ArrowLeft',
  Right: 'ArrowRight',
  Up: 'ArrowUp',
  Down: 'ArrowDown',
  Page_Up: 'PageUp',
  Page_Down: 'PageDown',
  Return: 'Enter',
  BackSpace: 'Backspace',
  ...Object.fromEntries(
    'Tab Escape Delete Insert Home End Pause PrintScreen ScrollLock'.split(' ').map((k) => [k, k]),
  ),
}
const keys = new Map()
const names = new Map()
for (const [name, key] of Object.entries({ ...named, ...symbols })) {
  keys.set(name.toLowerCase(), key)
  keys.set(key.toLowerCase(), key)
  names.set(key, name)
}
const modifiers = ['Ctrl', 'Alt', 'Shift', 'Meta']
function keyValue(value) {
  const lower = value.toLowerCase()
  return (
    keys.get(lower) ||
    (/^f(?:[1-9]|1\d|2[0-4])$/.test(lower)
      ? lower.toUpperCase()
      : /^[\p{L}\p{N}]$/u.test(lower)
        ? lower
        : undefined)
  )
}
function parse(value) {
  if (typeof value !== 'string') return
  const match = /^((?:<(?:ctrl|control|primary|shift|alt|meta|super)>)*)(.+)$/i.exec(value.trim())
  if (!match) return
  const prefix = match[1]
    .toLowerCase()
    .replace(/<(?:primary|control)>/g, '<ctrl>')
    .replaceAll('<super>', '<meta>')
  const mods = modifiers.filter((m) => prefix.includes('<' + m.toLowerCase() + '>'))
  const key = keyValue(match[2])
  // Plain text must still reach the terminal and the editor.
  if (!key || (key.length === 1 && !mods.some((m) => m !== 'Shift'))) return
  return { mods, key }
}
function parseList(text) {
  const list = text
    .split(',')
    .map((x) => x.trim())
    .filter(Boolean)
  for (const value of list) if (!parse(value)) throw Error('Invalid accelerator: ' + value)
  return list
}
function fromEvent(e) {
  if (e.isComposing || e.getModifierState?.('AltGraph')) return
  if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) return
  const key = keyValue(e.key)
  if (!key) return
  return { mods: modifiers.filter((m) => e[m.toLowerCase() + 'Key']), key }
}
function format({ mods, key }) {
  return mods.map((m) => '<' + m + '>').join('') + (names.get(key) || key)
}
function label({ mods, key }, mac) {
  const display =
    { PageUp: 'Page Up', PageDown: 'Page Down', ' ': 'Space' }[key] || key.replace(/^Arrow/, '')
  return [
    ...mods.map((m) => (mac && m === 'Meta' ? 'Cmd' : m)),
    display.length === 1 ? display.toUpperCase() : display,
  ].join('+')
}
module.exports = { parse, parseList, fromEvent, format, label }
