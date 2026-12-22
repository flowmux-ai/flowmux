// SPDX-License-Identifier: GPL-3.0-or-later
// GTK stores font sizes in points. Chromium applies page zoom to the
// entire window, so compensate for it after rounding the VTE point size.
const defaultPoints = 11
// A point is one pixel on macOS (72 DPI) and 4/3 pixels elsewhere (96 DPI).
function terminalPixels(size, percent, platform) {
  const points = Math.min(96, Math.max(4, Number(size) || defaultPoints))
  const zoom = Math.min(200, Math.max(50, Number(percent) || 100)) / 100
  const scaled = zoom === 1 ? points : Math.round(points * zoom)
  const dpi = platform === 'darwin' ? 72 : 96
  return (scaled * dpi) / (72 * zoom)
}

// Keep the choices aligned with valid_zoom_percentages in options_dialog.rs.
function zoomChoices(points, current) {
  const size = Number.isFinite(points) && points > 0 ? points : defaultPoints
  const best = new Map()
  for (let percent = 50; percent <= 200; percent++) {
    const exact = (size * percent) / 100
    const rendered = percent === 100 ? size : Math.round(exact)
    const error = Math.abs(exact - rendered)
    if (!best.has(rendered) || error < best.get(rendered).error)
      best.set(rendered, { percent, error })
  }
  const choices = new Set()
  for (const [rendered, { percent }] of best) {
    if (rendered === Math.round(size / 2)) choices.add(50)
    else if (rendered === size) choices.add(100)
    else if (rendered === Math.round(size * 2)) choices.add(200)
    else choices.add(percent)
  }
  // Font changes must never silently change the selected zoom.
  if (Number.isInteger(current)) choices.add(Math.max(50, Math.min(200, current)))
  return [...choices].sort((a, b) => a - b)
}
// Mirror recommended_families in options_dialog.rs. Preserve an override even
// when the computer no longer has that font installed.
function fontChoices(installed, curated, current) {
  const bases = curated.map((name) => name.toLowerCase())
  const ranks = new Map()
  for (const name of installed) {
    const key = name.toLowerCase()
    const rank = bases.findIndex((base) => key === base || key.startsWith(base + ' '))
    if (rank !== -1 && !ranks.has(key)) ranks.set(key, { name, rank, key })
  }
  const names = Array.from(ranks.values())
    .sort((a, b) => a.rank - b.rank || (a.key < b.key ? -1 : 1))
    .map((item) => item.name)
  if (current && !names.includes(current)) names.push(current)
  return names
}

function terminalFont(name, platform) {
  const base = '"JetBrains Mono Variable","Noto Sans KR Variable",monospace'
  // Use the GTK default on Linux when it is installed. Keep the packaged
  // faces for hosts without DejaVu and for Hangul fallback.
  if (!name && platform === 'linux') return '"DejaVu Sans Mono",' + base
  return name ? JSON.stringify(name) + ',' + base : base
}
// Electron bounds and work areas are both in device-independent pixels.
// Prefer the screen containing most of the window, then the primary screen.
function fitWindow(bounds, displays, primary) {
  if (
    !['x', 'y', 'width', 'height'].every((key) => Number.isSafeInteger(bounds[key])) ||
    bounds.width <= 0 ||
    bounds.height <= 0
  )
    return
  let target = primary?.workArea || displays[0]?.workArea
  let best = 0
  for (const { workArea: a } of displays) {
    const dx = Math.min(bounds.x + bounds.width, a.x + a.width) - Math.max(bounds.x, a.x)
    const dy = Math.min(bounds.y + bounds.height, a.y + a.height) - Math.max(bounds.y, a.y)
    if (dx > 0 && dy > 0 && dx * dy > best) {
      target = a
      best = dx * dy
    }
  }
  if (!target || target.width <= 0 || target.height <= 0) return
  const width = Math.min(bounds.width, target.width)
  const height = Math.min(bounds.height, target.height)
  return {
    x: Math.min(Math.max(bounds.x, target.x), target.x + target.width - width),
    y: Math.min(Math.max(bounds.y, target.y), target.y + target.height - height),
    width,
    height,
  }
}
module.exports = {
  fitWindow,
  defaultPoints,
  terminalPixels,
  zoomChoices,
  fontChoices,
  terminalFont,
}
