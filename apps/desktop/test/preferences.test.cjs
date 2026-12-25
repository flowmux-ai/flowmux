// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const path = require('node:path')
const os = require('node:os')
const { profile } = require('../profile.cjs')
const {
  parse,
  parseList,
  fromEvent,
  format,
  label,
  reservedBy,
  conflict,
} = require('../accelerators.cjs')
const { zoomChoices, fontChoices, terminalFont, terminalPixels } = require('../display.cjs')
test('Font choices keep installed variants in GTK order and preserve a custom selection', () => {
  const installed = [
    'D2Coding',
    'Fira Code Retina',
    'Iosevka Term',
    'ioseVka Term',
    'Fira Code',
    'Hackathon',
    'Arial',
    'Iosevka Aile',
    'Noto Sans Mono CJK KR',
  ]
  const curated = ['Fira Code', 'Hack', 'Iosevka', 'D2Coding', 'Noto Sans Mono']
  const choices = [
    'Fira Code',
    'Fira Code Retina',
    'Iosevka Aile',
    'Iosevka Term',
    'D2Coding',
    'Noto Sans Mono CJK KR',
  ]
  assert.deepEqual(fontChoices(installed, curated, 'D2Coding'), choices)
  assert.deepEqual(fontChoices(installed, curated, 'Handwritten'), [...choices, 'Handwritten'])
  assert.equal(terminalFont('0xProto'), '"0xProto",' + terminalFont(null))
  assert.match(terminalFont('D2Coding'), /Noto Sans KR Variable/)
  assert.match(terminalFont(null, 'linux'), /^"DejaVu Sans Mono"/)
  assert.equal(terminalFont('0xProto', 'linux'), terminalFont('0xProto'))
})
test('Terminal uses GTK point sizes with the page zoom applied once', () => {
  assert.equal(terminalPixels(), (11 * 96) / 72)
  assert.equal(terminalPixels(12), 16)
  assert.equal(terminalPixels(10.5, 100), 14)
  assert.equal(terminalPixels(12, 150) * 1.5, 24)
  assert.ok(Math.abs(terminalPixels(12, 108) * 1.08 - (13 * 96) / 72) < 1e-6)
  assert.deepEqual(zoomChoices(), zoomChoices(11))
})
test('A point is one pixel on macOS and 4/3 pixels on Linux and Windows', () => {
  assert.equal(terminalPixels(undefined, 100, 'darwin'), 11)
  assert.equal(terminalPixels(16, 75, 'darwin') * 0.75, 12)
  assert.equal(terminalPixels(12, 150, 'darwin') * 1.5, 18)
  for (const platform of ['linux', 'win32']) {
    assert.equal(terminalPixels(12, 100, platform), 16)
    assert.equal(terminalPixels(16, 75, platform) * 0.75, 16)
  }
})
test('Zoom matches the GTK reference at 12 pt and keeps a saved zoom after a font change', () => {
  assert.deepEqual(
    zoomChoices(12),
    [50, 58, 67, 75, 83, 92, 100, 108, 117, 125, 133, 142, 150, 158, 167, 175, 183, 192, 200],
  )
  assert(zoomChoices(14, 108).includes(108))
  for (let points = 4; points <= 96; points++) {
    const sizes = zoomChoices(points).map((x) => Math.round((points * x) / 100))
    const all = Array.from({ length: 151 }, (_, i) => Math.round((points * (i + 50)) / 100))
    assert.deepEqual(sizes, [...new Set(all)])
  }
})
test('GTK names and captured DOM keys dispatch the same accelerator', () => {
  for (const [key, name, hint] of [
    ['ArrowLeft', 'Left', 'Left'],
    ['PageDown', 'Page_Down', 'Page Down'],
    ['Enter', 'Return', 'Enter'],
    [' ', 'space', 'Space'],
    [',', 'comma', ','],
    [';', 'semicolon', ';'],
    ['\\', 'backslash', '\\'],
    ['F12', 'F12', 'F12'],
    ['J', 'j', 'J'],
  ]) {
    const pressed = fromEvent({ key, ctrlKey: true, shiftKey: true })
    assert.deepEqual(pressed, parse('<Shift><Control>' + name))
    assert.equal(format(pressed), '<Ctrl><Shift>' + name)
    assert.equal(label(pressed, false), 'Ctrl+Shift+' + hint)
  }
  assert.equal(label(parse('<Meta>Page_Up'), true), 'Cmd+Page Up')
  assert.equal(format(parse('<Primary>a')), '<Ctrl>a')
})
test('Keypad, menu and left-tab names follow GDK and system shortcuts are flagged', () => {
  for (const state of [{ keyCode: 229 }, { nativeEvent: { isComposing: true } }])
    assert.equal(fromEvent({ key: 'k', ctrlKey: true, ...state }), undefined)
  const keypad = fromEvent({ key: '+', code: 'NumpadAdd', ctrlKey: true })
  assert.equal(format(keypad), '<Ctrl>KP_Add')
  assert.deepEqual(parse('<Ctrl>kp_add'), keypad)
  assert.notEqual(format(fromEvent({ key: '+', code: 'Equal', ctrlKey: true })), '<Ctrl>KP_Add')
  assert.equal(
    format(fromEvent({ key: 'Enter', code: 'NumpadEnter', altKey: true })),
    '<Alt>KP_Enter',
  )
  assert.equal(format(fromEvent({ key: 'End', code: 'Numpad1', ctrlKey: true })), '<Ctrl>End')
  assert.equal(fromEvent({ key: '1', code: 'Numpad1' }), undefined)
  assert.equal(label(parse('<Ctrl>KP_7'), false), 'Ctrl+Keypad 7')
  assert.equal(format(parse('<Shift>Menu')), '<Shift>Menu')
  assert.equal(format(fromEvent({ key: 'ContextMenu', shiftKey: true })), '<Shift>Menu')
  assert.equal(format(parse('<Ctrl><Shift>ISO_Left_Tab')), '<Ctrl><Shift>Tab')
  assert.match(reservedBy(parse('<Super>space'), 'darwin'), /Spotlight/)
  assert.equal(reservedBy(parse('<Ctrl>space'), 'darwin'), undefined)
  assert.match(reservedBy(parse('<Alt>Tab'), 'win32'), /switches/)
  assert.match(reservedBy(parse('<Super>e'), 'win32'), /system/)
  assert.equal(reservedBy(parse('<Super>e'), 'darwin'), undefined)
  assert.equal(reservedBy(parse('<Ctrl><Shift>t'), 'linux'), undefined)
})
test('A shortcut edit reports the other owner and allows unbinding, as in GTK', () => {
  const others = [
    ['New workspace', ['<Control>n']],
    ['Close tab', ['<Ctrl><Shift>w', '<Alt>w']],
    ['Unbound action', []],
  ]
  const clash = conflict(['F6', '<ctrl>N'], others)
  assert.equal(clash.owner, 'New workspace')
  assert.equal(label(clash.item, false), 'Ctrl+N')
  assert.equal(conflict(['<Primary><Shift>W'], others).owner, 'Close tab')
  assert.equal(conflict(['<Alt>w'], others).owner, 'Close tab')
  assert.equal(conflict(['<Ctrl><Alt>n'], others), undefined)
  assert.equal(conflict([], others), undefined)
  assert.equal(conflict(['<Ctrl>n'], [['New workspace', []]]), undefined)
})
test('Shortcut lists validate every binding and leave typing, composition and AltGr alone', () => {
  assert.deepEqual(parseList(' ,  , '), [])
  assert.deepEqual(parseList(' <Alt>w, F6, '), ['<Alt>w', 'F6'])
  for (const invalid of [
    '<Ctrl>',
    '<Ctrl>j, <Foo>p',
    'Shift+F3',
    '<Ctrl>Unknown',
    'a',
    '<Shift>Z',
    '<Alt>F25',
  ]) {
    assert.throws(() => parseList(invalid), /Invalid accelerator/)
  }
  assert.equal(fromEvent({ key: 'a', shiftKey: true }), undefined)
  assert.equal(fromEvent({ key: 'j', ctrlKey: true, isComposing: true }), undefined)
  assert.equal(
    fromEvent({
      key: '@',
      ctrlKey: true,
      altKey: true,
      getModifierState: (name) => name === 'AltGraph',
    }),
    undefined,
  )
  assert.equal(fromEvent({ key: 'Control', ctrlKey: true }), undefined)
})
test('Field edits merge with live preferences and reset only their own controls across reopen', async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-options-'))
  t.after(() => fs.rm(root, { recursive: true, force: true }))
  const instance = profile(root, true, {})
  const keep = { native_setting: { preserved: true }, agent_sort_mode: 'activity', theme: 'light' }
  instance.configure({
    ...keep,
    zoom_percent: 110,
    keybindings: { old: ['F2'] },
    theme_overrides: { cursor: '#112233' },
  })
  instance.configure({
    keybindings: { another: ['F4'] },
    theme_overrides: { background: '#fffaaa' },
  })
  instance.configure({ keybindings: { old: null }, theme_overrides: { cursor: null } })
  instance.configure({
    default_shell: '/bin/sh',
    agent_bar_mode: true,
    default_browser_engine: { kind: 'custom', name: 'work' },
    agent_notification_target: 'both',
    process_isolation: 'off',
    child_oom_score_adj: 300,
    pane_memory_high: '1G',
    pane_memory_max: '2G',
  })
  instance.configure(undefined, true)
  const reopened = profile(root, true, {})
  assert.deepEqual(reopened.options, {
    ...keep,
    agent_bar_mode: false,
    keybindings: { another: ['F4'] },
    theme_overrides: { background: '#fffaaa' },
  })
  reopened.configure({ keybindings: {} })
  assert.deepEqual(reopened.options.keybindings, {})
  assert.deepEqual(reopened.options.theme_overrides, { background: '#fffaaa' })
})

test('Disabling browser persistence drops page titles while keeping user tab names', async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-private-'))
  t.after(() => fs.rm(root, { recursive: true, force: true }))
  const instance = profile(root, true, {})
  instance.configure({ persist_browser_session: false })
  const kind = { type: 'browser', initial_url: 'https://example.org/private?x=1#secret' }
  const tabs = [
    { kind, title: 'Private page' },
    { kind, title: 'My tab', title_locked: true },
  ]
  instance.update({ spaces: [{ tabs }] })
  instance.finish({ isDestroyed: () => true })
  const saved = JSON.parse(await fs.readFile(path.join(root, 'layout.json'), 'utf8'))
  assert.deepEqual(
    saved.spaces[0].tabs.map((t) => t.title),
    ['Browser', 'My tab'],
  )
  assert.equal(tabs[0].title, 'Private page')
  assert.equal(saved.spaces[0].tabs[0].kind.initial_url, 'about:blank')
  assert.equal(kind.initial_url, 'https://example.org/private?x=1#secret')
  instance.configure({ persist_browser_session: true })
  tabs.push({ kind: { type: 'browser', initial_url: 'https://user:pass@example.org/' } })
  instance.finish({ isDestroyed: () => true })
  const persisted = JSON.parse(await fs.readFile(path.join(root, 'layout.json'), 'utf8'))
  assert.deepEqual(
    persisted.spaces[0].tabs.map((t) => t.kind.initial_url),
    ['https://example.org/private', 'https://example.org/private', 'about:blank'],
  )
})

test('frequent layout events cannot postpone saving', async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-layout-'))
  t.after(() => fs.rm(root, { recursive: true, force: true }))
  const instance = profile(root, true, {})
  const file = path.join(root, 'layout.json')
  const events = setInterval(() => instance.update({ spaces: [{ tabs: [] }] }), 50)
  t.after(() => clearInterval(events))
  for (let i = 0; i < 40 && !require('node:fs').existsSync(file); i++)
    await new Promise((resolve) => setTimeout(resolve, 50))
  assert.ok(require('node:fs').existsSync(file))
  clearInterval(events)
  instance.finish({ isDestroyed: () => true })
})

test('the window reopens maximized with its earlier size', () => {
  const root = require('node:fs').mkdtempSync(path.join(os.tmpdir(), 'flowmux-window-'))
  const display = {
    getAllDisplays: () => [{ workArea: { x: 0, y: 0, width: 1920, height: 1080 } }],
  }
  const instance = profile(root, false, display)
  assert.equal(instance.maximized, false)
  const win = {
    isDestroyed: () => false,
    getNormalBounds: () => ({ x: 40, y: 50, width: 1000, height: 700 }),
    isMaximized: () => true,
  }
  instance.finish(win)
  const reopened = profile(root, false, display)
  assert.deepEqual(reopened.bounds, { x: 40, y: 50, width: 1000, height: 700 })
  assert.equal(reopened.maximized, true)
  // Test windows never reuse a saved size.
  assert.equal(profile(root, true, display).maximized, false)
})

test('Unplugged and resized displays keep the title bar and controls reachable', () => {
  const { fitWindow } = require('../display.cjs')
  const primary = { scaleFactor: 1, workArea: { x: 0, y: 32, width: 1280, height: 768 } }
  const left = { scaleFactor: 2, workArea: { x: -1400, y: -200, width: 1400, height: 900 } }
  const pos = { x: -1330, y: -145, width: 1150, height: 828 }
  assert.deepEqual(fitWindow(pos, [primary, left], primary), pos)
  assert.deepEqual(fitWindow(pos, [primary], primary), { x: 0, y: 32, width: 1150, height: 768 })
  assert.deepEqual(fitWindow({ ...pos, x: 1400 }, [left, primary], primary), {
    x: 130, y: 32, width: 1150, height: 768,
  })
  assert.equal(fitWindow({ ...pos, width: -1 }, [primary]), undefined)
})

test('macOS Option characters and non-Latin layouts still match shortcuts', () => {
  for (const [event, name] of [
    [{ key: '¡', code: 'Digit1', keyCode: 49, altKey: true }, '<Alt>1'],
    [{ key: '∑', code: 'KeyW', altKey: true }, '<Alt>w'],
    // A French layout has W on another key.
    [{ key: '‹', code: 'KeyZ', keyCode: 87, altKey: true }, '<Alt>w'],
    [{ key: 'Е', code: 'KeyT', keyCode: 84, ctrlKey: true, shiftKey: true }, '<Ctrl><Shift>t'],
    [{ key: 'ㅅ', code: 'KeyT', keyCode: 84, ctrlKey: true }, '<Ctrl>t'],
  ])
    assert.equal(format(fromEvent(event)), name)
  // Option also composes ASCII. Elsewhere Alt leaves the layout's own symbol alone.
  const symbol = { key: '[', code: 'Digit5', keyCode: 53, altKey: true }
  assert.equal(format(fromEvent(symbol, true)), '<Alt>5')
  assert.equal(format(fromEvent(symbol, false)), format(parse('<Alt>bracketleft')))
  assert.equal(format(fromEvent({ key: 'z', code: 'KeyY', keyCode: 90, ctrlKey: true })), '<Ctrl>z')
})
