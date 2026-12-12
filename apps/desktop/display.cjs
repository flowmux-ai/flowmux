// SPDX-License-Identifier: GPL-3.0-or-later
// Keep the choices aligned with valid_zoom_percentages in options_dialog.rs.
function zoomChoices(points, current) {
  const size = Number.isFinite(points) && points > 0 ? points : 14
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
module.exports = { zoomChoices }
