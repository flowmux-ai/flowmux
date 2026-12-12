// SPDX-License-Identifier: GPL-3.0-or-later
export const themes = FLOWMUX_THEMES
export const zoomSteps = [80, 90, 100, 110, 125, 150, 175, 200]
export const validColor = (x) => typeof x === 'string' && /^#[a-f0-9]{6}$/i.test(x)
export function palette(options) {
  const preset = themes[options.theme]?.colors
  const colors = {
    ...(preset ||
      (options.theme === 'light'
        ? themes['flowmux-contrast-light'].colors
        : themes['one-dark'].colors)),
  }
  if (!preset && options.theme !== 'light')
    Object.assign(colors, {
      foreground: '#e7e9ee',
      cursor: '#f1efde',
      selectionBackground: '#535b6d',
    })
  for (const [key, field] of Object.entries({
    foreground: 'foreground',
    background: 'background',
    cursor: 'cursor',
    selection_background: 'selectionBackground',
    selection_foreground: 'selectionForeground',
  })) {
    const value = options.theme_overrides?.[key]
    if (validColor(value)) colors[field] = value
  }
  return colors
}
export function lightTheme(options) {
  const [, r, g, b] = palette(options).background.match(/^#(..)(..)(..)$/)
  return parseInt(r, 16) * 0.299 + parseInt(g, 16) * 0.587 + parseInt(b, 16) * 0.114 > 145
}
