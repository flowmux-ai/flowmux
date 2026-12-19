// SPDX-License-Identifier: GPL-3.0-or-later
export const themes = FLOWMUX_THEMES
export const zoomSteps = [80, 90, 100, 110, 125, 150, 175, 200]
export const validColor = (x) => typeof x === 'string' && /^#[a-f0-9]{6}$/i.test(x)
export function autoFocusColor(opt) {
  return (
    opt.focus_border_auto ??
    ((!opt.focus_border_color || opt.focus_border_color === '#fff4b3') &&
      (opt.focus_border_opacity ?? 30) === 30)
  )
}
export function focusColor(opt) {
  if (!autoFocusColor(opt) && validColor(opt.focus_border_color)) return opt.focus_border_color
  return autoFocusColor(opt) && lightTheme(opt) ? '#175cd3' : '#fff4b3'
}
export function focusOpacity(opt) {
  if (autoFocusColor(opt)) return lightTheme(opt) ? 100 : 30
  return Math.min(100, Math.max(0, opt.focus_border_opacity ?? 30))
}
// GTK's built-in look: the "default" preset and an unset theme without a user
// theme file (DEFAULT_BG, DEFAULT_FG and DEFAULT_PALETTE).
export const ansiNames =
  'black red green yellow blue magenta cyan white brightBlack brightRed brightGreen brightYellow brightBlue brightMagenta brightCyan brightWhite'.split(
    ' ',
  )
const ansi =
  '#5c6370 #cc6666 #b5bd68 #f0c674 #81a2be #b294bb #8abeb7 #c5c8c6 #7f848e #d54e53 #b9ca4a #e7c547 #7aa6da #c397d8 #70c0b1 #eaeaea'.split(
    ' ',
  )
const gtkDefault = {
  background: '#282c34',
  foreground: '#ffffff',
  ...Object.fromEntries(ansiNames.map((key, i) => [key, ansi[i]])),
}
export function palette(options) {
  // `dark` and `light` are earlier desktop-only choices, kept for saved profiles.
  const colors = {
    ...(themes[options.theme]?.colors ||
      (options.theme === 'light'
        ? themes['flowmux-contrast-light'].colors
        : options.theme === 'dark'
          ? {
              ...themes['one-dark'].colors,
              foreground: '#e7e9ee',
              cursor: '#f1efde',
              selectionBackground: '#535b6d',
            }
          : gtkDefault)),
  }
  if (!options.theme && options.user_theme) Object.assign(colors, options.user_theme.colors)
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
  // As in GTK, a theme without a cursor color uses the resolved text color.
  colors.cursor ||= colors.foreground
  return colors
}
export function lightTheme(options) {
  const [, r, g, b] = palette(options).background.match(/^#(..)(..)(..)$/)
  return parseInt(r, 16) * 0.299 + parseInt(g, 16) * 0.587 + parseInt(b, 16) * 0.114 > 145
}
