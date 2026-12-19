// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useRef } from 'react'
import { getSession } from './terminal'
import { ansiNames } from './themes'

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
  const cols = Math.min(240, term.cols)
  const rows = Math.min(100, term.rows)
  canvas.width = Math.min(720, cols * 9)
  canvas.height = Math.min(480, rows * 16)
  const ctx = canvas.getContext('2d', { alpha: false })
  const theme = term.options.theme
  ctx.fillStyle = theme.background
  ctx.fillRect(0, 0, canvas.width, canvas.height)
  ctx.scale(canvas.width / (cols * 9), canvas.height / (rows * 16))
  ctx.font = '14px ' + term.options.fontFamily
  const grid = term.buffer.active
  const cell = grid.getNullCell()
  const start = grid.viewportY + term.rows - rows
  for (let row = 0; row < rows; row++) {
    const line = grid.getLine(start + row)
    if (!line) break
    for (let col = 0; col < cols; col++) {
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
        ctx.fillRect(col * 9, row * 16, cell.getWidth() * 9, 16)
      }
      if (text && !cell.isInvisible()) {
        ctx.fillStyle = fg
        ctx.fillText(text, col * 9, row * 16 + 13)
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
    let listener, timer
    const release = () => {
      listener?.dispose()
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
      listener = term.onWriteParsed(() => {
        if (!timer) timer = view.setTimeout(draw, 500)
      })
    })
    observer.observe(canvas)
    return () => {
      observer.disconnect()
      release()
    }
  }, [id])
  return <canvas ref={ref} />
}
