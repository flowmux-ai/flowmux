// SPDX-License-Identifier: GPL-3.0-or-later
function bubbles(candidates, width, height, scale) {
  const positions = new Map()
  const zoom = Math.min(1, Math.max(0.8, scale / 2))
  const w = 156 * zoom,
    h = 46 * zoom
  if (width < w + 8 || height < h + 8) return positions
  const rank = (c) => (c.focus ? 0 : c.state === 'blocked' ? 1 : 2)
  for (const c of candidates.slice().sort((a, b) => rank(a) - rank(b))) {
    const left = Math.max(4, Math.min(c.x * scale - w / 2, width - w - 4))
    const above = (c.y - 38) * scale - 16 * Math.max(1, scale) - h
    for (const offset of [0, -h - 4, h + 4]) {
      const top = Math.max(4, Math.min(above + offset, height - h - 4))
      if (
        Array.from(positions.values()).some(
          (b) => Math.abs(left - b.left) < w + 4 && Math.abs(top - b.top) < h + 4,
        )
      )
        continue
      positions.set(c.id, { left, top, transform: 'scale(' + zoom + ')' })
      break
    }
  }
  return positions
}
module.exports = { bubbles }
