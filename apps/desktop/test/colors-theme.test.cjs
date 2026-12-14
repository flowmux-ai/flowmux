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
