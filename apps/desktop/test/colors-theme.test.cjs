// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')

test('Default and unset themes use the GTK built-in look; saved desktop choices still load', async () => {
  globalThis.FLOWMUX_THEMES = {
    'one-dark': { name: 'One Dark', colors: { background: '#282c34', foreground: '#abb2bf' } },
    'flowmux-contrast-light': { name: 'Light', colors: { background: '#fbfbfa' } },
  }
  const { palette, lightTheme } = await import('../src/themes.js')
  for (const theme of [undefined, null, '', 'default', 'removed-preset']) {
    const colors = palette({ theme })
    assert.equal(colors.background, '#282c34')
    assert.equal(colors.foreground, '#ffffff')
    assert.equal(colors.cursor, '#ffffff')
    assert.equal(colors.black, '#5c6370')
    assert.equal(colors.brightWhite, '#eaeaea')
  }
  assert.equal(palette({ theme: 'one-dark' }).cursor, '#abb2bf')
  assert.equal(palette({ theme_overrides: { foreground: '#123456' } }).cursor, '#123456')
  assert.equal(palette({ theme: 'dark' }).foreground, '#e7e9ee')
  assert.ok(lightTheme({ theme: 'light' }))
})

test('User theme colours, fonts and ANSI indices follow the GTK file and override precedence', async () => {
  const { parseTheme } = require('../theme-file.cjs')
  const { palette } = await import('../src/themes.js')
  const user_theme = parseTheme(`
    background = #fafafa # comment
    foreground = #123456
    cursor-color = #234567
    chat-background = #654321
    palette = 3 #112233
    palette = 9=#445566
    palette = 16=#aaaaaa
    palette = 4=#abc
    selection-background = bad
    font-family = IBM Plex Mono
    font-size = 15.5
    unrelated = #ff0000
  `)
  assert.deepEqual(user_theme, {
    colors: {
      background: '#fafafa',
      foreground: '#123456',
      cursor: '#234567',
      yellow: '#112233',
      blue: '#aabbcc',
      brightRed: '#445566',
    },
    chat_background: '#654321',
    font_family: 'IBM Plex Mono',
    font_size: 15.5,
  })
  assert.equal(palette({ user_theme }).yellow, '#112233')
  assert.equal(palette({ user_theme, theme: 'default' }).background, '#282c34')
  assert.equal(palette({ user_theme, theme_overrides: { cursor: '#bb0000' } }).cursor, '#bb0000')
})
