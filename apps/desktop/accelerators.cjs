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
// The keypad keeps its own GDK names; DOM reports them through KeyboardEvent.code.
const keypad = {
  KP_Add: 'NumpadAdd',
  KP_Subtract: 'NumpadSubtract',
  KP_Multiply: 'NumpadMultiply',
  KP_Divide: 'NumpadDivide',
  KP_Decimal: 'NumpadDecimal',
  KP_Enter: 'NumpadEnter',
  ...Object.fromEntries([...'0123456789'].map((n) => ['KP_' + n, 'Numpad' + n])),
}
const keys = new Map([
  ['iso_left_tab', 'Tab'],
  ['menu', 'ContextMenu'],
  ['contextmenu', 'ContextMenu'],
])
const names = new Map([['ContextMenu', 'Menu']])
for (const [name, key] of Object.entries({ ...named, ...symbols, ...keypad })) {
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
// React wraps KeyboardEvent and does not always expose isComposing.
// Some IMEs mark their final key with 229 after compositionend.
function composing(event) {
  const key = event.nativeEvent || event
  return key.isComposing || key.keyCode === 229
}
// The letter or digit on the key itself. macOS Option composes another character
// ('¡' for 1, or '[' for 5 on a German layout), and non-Latin layouts have no Latin
// letters. keyCode follows the active Latin layout; events forwarded from a browser
// tab only carry the position.
function baseKey(e, mac) {
  const known = (e.keyCode >= 48 && e.keyCode <= 57) || (e.keyCode >= 65 && e.keyCode <= 90)
  const composed = !/^[\x20-\x7e]$/.test(e.key) || (mac && known && e.altKey)
  if (e.key.length !== 1 || !composed) return
  return (
    known ? String.fromCharCode(e.keyCode) : /^(?:Key|Digit)([A-Z0-9])$/.exec(e.code)?.[1]
  )?.toLowerCase()
}
function fromEvent(e, mac = globalThis.flowmux?.platform === 'darwin') {
  if (composing(e) || e.getModifierState?.('AltGraph')) return
  if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) return
  // With Num Lock off the keypad sends navigation keys, as GTK's KP_End does.
  const pad = /^Numpad/.test(e.code) && (e.key.length === 1 || e.key === 'Enter')
  const key = keyValue(pad ? e.code : baseKey(e, mac) || e.key)
  if (!key) return
  return { mods: modifiers.filter((m) => e[m.toLowerCase() + 'Key']), key }
}
function format({ mods, key }) {
  return mods.map((m) => '<' + m + '>').join('') + (names.get(key) || key)
}
function label({ mods, key }, mac) {
  const display =
    { PageUp: 'Page Up', PageDown: 'Page Down', ' ': 'Space', ContextMenu: 'Menu' }[key] ||
    key.replace(/^Arrow/, '').replace(/^Numpad/, 'Keypad ')
  return [
    ...mods.map((m) => (mac && m === 'Meta' ? 'Cmd' : m)),
    display.length === 1 ? display.toUpperCase() : display,
  ].join('+')
}
// Shortcuts the desktop shell takes before any application sees the key.
const reserved = {
  darwin: {
    '<Meta>Tab': 'switches applications',
    '<Meta>space': 'opens Spotlight',
    '<Ctrl><Meta>q': 'locks the screen',
    '<Alt><Meta>Escape': 'opens Force Quit',
    '<Shift><Meta>3': 'takes a screenshot',
    '<Shift><Meta>4': 'takes a screenshot',
    '<Shift><Meta>5': 'opens screenshot options',
    '<Ctrl>Up': 'opens Mission Control',
    '<Ctrl>Down': 'shows application windows',
    '<Ctrl>Left': 'switches spaces',
    '<Ctrl>Right': 'switches spaces',
  },
  win32: {
    '<Alt>Tab': 'switches windows',
    '<Alt>Escape': 'cycles windows',
    '<Ctrl><Alt>Delete': 'opens the security screen',
    '<Ctrl><Shift>Escape': 'opens Task Manager',
    '<Ctrl>Escape': 'opens Start',
    PrintScreen: 'takes a screenshot',
  },
  linux: {
    '<Alt>Tab': 'switches windows',
    '<Alt>F2': 'opens the run dialog in some desktops',
    '<Ctrl><Alt>Delete': 'opens the log-out dialog in some desktops',
    '<Ctrl><Alt>Left': 'switches workspaces in some desktops',
    '<Ctrl><Alt>Right': 'switches workspaces in some desktops',
    '<Ctrl><Alt>Up': 'switches workspaces in some desktops',
    '<Ctrl><Alt>Down': 'switches workspaces in some desktops',
  },
}
// Windows keeps the Windows key; desktop Linux binds most of it too.
function reservedBy(item, platform) {
  const table = reserved[platform] || reserved.linux
  const reason = table[format(item)]
  if (reason) return reason
  if (platform !== 'darwin' && item.mods.includes('Meta')) return 'is usually taken by the system'
}
// The first accelerator in list that another action already uses, as in GTK's
// keybinding editor. others holds [action label, accelerators] pairs.
function conflict(list, others) {
  const owners = new Map()
  for (const [owner, values] of others)
    for (const value of values) {
      const item = parse(value)
      if (item && !owners.has(format(item))) owners.set(format(item), owner)
    }
  for (const value of list) {
    const item = parse(value)
    const owner = item && owners.get(format(item))
    if (owner) return { item, owner }
  }
}
module.exports = { composing, parse, parseList, fromEvent, format, label, reservedBy, conflict }
