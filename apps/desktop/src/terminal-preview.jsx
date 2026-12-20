// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useRef } from 'react'
import { getSession } from './terminal'
import { ansiNames } from './themes'
import { rowReader } from '../compact.cjs'

function indexed(theme, index) {
  if (index < 16) return theme[ansiNames[index]] || theme.foreground
  if (index >= 232) {
    const grey = 8 + 10 * (index - 232)
    return 'rgb(' + grey + ',' + grey + ',' + grey + ')'
  }
  const channel = (v) => (v ? 55 + v * 40 : 0)
  const n = index - 16
  return 'rgb(' + [Math.floor(n / 36), Math.floor(n / 6) % 6, n % 6].map(channel) + ')'
}
const rgb = (n) => '#' + n.toString(16).padStart(6, '0')

// Paint from xterm's parsed viewport. Never reparent, focus or resize the PTY.
// Bound both canvas allocation and work for very wide saved layouts.
function paint(canvas, term) {
  const { cols, rows } = term
  // Scale both axes together. Independently clipping columns and rows
  // discarded the right side of wide panes and the top of tall ones.
  const scale = Math.min(1, 720 / (cols * 9), 480 / (rows * 16))
  // Assigning either dimension resets the drawing buffer even if unchanged.
  const width = Math.max(1, Math.round(cols * 9 * scale))
  const height = Math.max(1, Math.round(rows * 16 * scale))
  if (canvas.width !== width) canvas.width = width
  if (canvas.height !== height) canvas.height = height
  const ctx = canvas.getContext('2d', { alpha: false })
  const theme = term.options.theme
  ctx.fillStyle = theme.background
  ctx.fillRect(0, 0, canvas.width, canvas.height)
  const cw = canvas.width / cols
  const ch = canvas.height / rows
  ctx.font = 14 * scale + 'px ' + term.options.fontFamily
  const grid = term.buffer.active
  const cell = grid.getNullCell()
  const read = rowReader()
  // Sample only when several cells map to the same canvas pixel.
  const rowStep = Math.ceil(rows / canvas.height)
  const colStep = Math.ceil(cols / canvas.width)
  for (let row = 0; row < rows; row += rowStep) {
    const line = read(grid.getLine(grid.viewportY + row))
    if (!line) break
    for (let col = 0; col < cols; col += colStep) {
      if (!line.getCell(col, cell) || !cell.getWidth()) continue
      const text = cell.getChars()
      if (!text && cell.isBgDefault() && !cell.isInverse()) continue
      let fg = cell.isFgDefault()
        ? theme.foreground
        : cell.isFgRGB()
          ? rgb(cell.getFgColor())
          : indexed(theme, cell.getFgColor())
      let bg = cell.isBgDefault()
        ? theme.background
        : cell.isBgRGB()
          ? rgb(cell.getBgColor())
          : indexed(theme, cell.getBgColor())
      if (cell.isInverse()) [fg, bg] = [bg, fg]
      if (bg !== theme.background) {
        ctx.fillStyle = bg
        // Round both edges to avoid dark seams between adjacent cells.
        const x = Math.round(col * cw)
        const y = Math.round(row * ch)
        ctx.fillRect(
          x,
          y,
          Math.round((col + Math.max(cell.getWidth(), colStep)) * cw) - x,
          Math.round((row + rowStep) * ch) - y,
        )
      }
      if (text && !cell.isInvisible()) {
        ctx.fillStyle = fg
        ctx.fillText(text, col * cw, row * ch + 13 * scale)
      }
    }
  }
}

export function TerminalPreview({ id }) {
  const ref = useRef(null)
  useEffect(() => {
    const canvas = ref.current
    const view = canvas.ownerDocument.defaultView
    const term = getSession(id)?.term
    if (!term) return
    let listener, resize, timer
    const release = () => {
      listener?.dispose()
      resize?.dispose()
      view.clearTimeout(timer)
      timer = null
      canvas.width = canvas.height = 0
    }
    const observer = new view.IntersectionObserver(([entry]) => {
      release()
      if (!entry.isIntersecting) return
      const draw = () => {
        timer = null
        paint(canvas, term)
      }
      draw()
      const schedule = () => {
        if (!timer) timer = view.setTimeout(draw, 500)
      }
      listener = term.onWriteParsed(schedule)
      resize = term.onResize(schedule)
    })
    observer.observe(canvas)
    return () => {
      observer.disconnect()
      release()
    }
  }, [id])
  return <canvas ref={ref} />
}
