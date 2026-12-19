// SPDX-License-Identifier: GPL-3.0-or-later
// Mirrors agent_office/layout.rs. Desktop textures are at twice the
// logical art resolution. Room names and the four pixel gaps stay unscaled.
function arrange(plans, width, height) {
  if (!plans.length || width <= 0 || height <= 0) return []
  const order = plans.map((p, i) => i)
  const area = (i) => plans[i].width * plans[i].height
  order.sort((a, b) => area(b) - area(a))
  const eps = 1e-6
  function pack(scale) {
    let skyline = [{ x: 0, right: width + 4, y: 0 }]
    const boxes = []
    for (const i of order) {
      // The Cairo texture rounds out to full pixels. Fit the logical
      // 16:9 plan before applying the fixed header and border.
      const artWidth = Math.min(plans[i].width, (plans[i].height * 16) / 9) * scale
      const w = artWidth + 6
      const h = (artWidth * 9) / 16 + 34
      let best
      for (const { x } of skyline) {
        const right = x + w
        if (right > width + 4 + eps) break
        let y = 0
        for (const s of skyline) {
          if (s.x >= right - eps) break
          if (s.right > x + eps) y = Math.max(y, s.y)
        }
        if (y + h <= height + 4 + eps && (!best || y < best.y - eps)) best = { x, y, right }
      }
      if (!best) return
      const { x, y, right } = best
      boxes[i] = { left: x, top: y, width: w - 4, height: h - 4 }
      const next = []
      for (const s of skyline) {
        if (s.right <= x + eps || s.x >= right - eps) next.push(s)
        else if (s.right > right + eps) next.push({ ...s, x: right })
      }
      next.push({ x, right, y: y + h })
      skyline = next.sort((a, b) => a.x - b.x)
    }
    return boxes
  }
  let lo = 0.01,
    hi = 2
  let boxes = pack(hi)
  if (!boxes) {
    for (let n = 0; n < 40; n++) {
      const mid = (lo + hi) / 2
      const fit = pack(mid)
      if (fit) {
        lo = mid
        boxes = fit
      } else hi = mid
    }
  }
  if (!boxes) return []
  const dx = (width - Math.max(...boxes.map((b) => b.left + b.width))) / 2
  const dy = (height - Math.max(...boxes.map((b) => b.top + b.height))) / 2
  for (const b of boxes) {
    b.left = Math.round(b.left + dx)
    b.top = Math.round(b.top + dy)
  }
  return boxes
}

function daylight(hour) {
  return hour < 5 || hour >= 19 ? 3 : hour < 7 ? 0 : hour < 17 ? 1 : 2
}

// Each GTK clock hand consists of whole pixels, including the centre.
function hands(hour, minute) {
  const hand = (turn, length) =>
    Array.from({ length }, (_, step) => {
      const angle = turn * 2 * Math.PI
      return [Math.floor(7 + Math.sin(angle) * step), Math.floor(7 - Math.cos(angle) * step)]
    })
  return [hand((hour % 12) / 12 + minute / 720, 3), hand(minute / 60, 5)]
}

function bubbles(candidates, width, height, scale) {
  const positions = new Map()
  const zoom = Math.min(1, Math.max(0.8, scale))
  const w = 156 * zoom,
    h = 46 * zoom
  if (width < w + 8 || height < h + 8) return positions
  const rank = (c) => (c.focus ? 0 : c.state === 'blocked' ? 1 : 2)
  for (const c of candidates.slice().sort((a, b) => rank(a) - rank(b))) {
    const left = Math.max(4, Math.min(c.x * scale - w / 2, width - w - 4))
    const above = (c.y - 76) * scale - 16 * Math.max(1, 2 * scale) - h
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
module.exports = { arrange, daylight, hands, bubbles }
