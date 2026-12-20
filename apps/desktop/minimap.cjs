// SPDX-License-Identifier: GPL-3.0-or-later
const { rowReader } = require('./compact.cjs')

// Match terminal_minimap.rs. A preview is a contiguous window ending at
// the latest line, not a sample spread across all the saved scrollback.
const names =
  'black red green yellow blue magenta cyan white brightBlack brightRed brightGreen brightYellow brightBlue brightMagenta brightCyan brightWhite'.split(
    ' ',
  )
const rgb = (hex) => parseInt(hex.slice(1), 16)
const ansi = new Uint32Array(256)
const cube = [0, 95, 135, 175, 215, 255]
for (let i = 0; i < 216; i++)
  ansi[16 + i] = (cube[Math.floor(i / 36)] << 16) | (cube[Math.floor(i / 6) % 6] << 8) | cube[i % 6]
for (let i = 0; i < 24; i++) ansi[232 + i] = (8 + i * 10) * 0x010101

function windowTop(buffer, height, rows, offset, follow) {
  const last = Math.max(0, buffer.length - height)
  const top = Math.max(0, last - offset)
  if (!follow) return top
  if (buffer.viewportY < top) return Math.max(0, buffer.viewportY)
  if (buffer.viewportY + rows > top + height)
    return Math.min(last, Math.max(0, buffer.viewportY + rows - height))
  return top
}

function raster(image, buffer, top, cols, theme, first = 0) {
  const { width, height, data } = image
  const foreground = rgb(theme.foreground)
  for (let i = 0; i < 16; i++) ansi[i] = rgb(theme[names[i]])
  const cell = buffer.getNullCell()
  const read = rowReader()
  data.fill(0, first * width * 4)
  // Only sample columns with a pixel center. Reuse one xterm cell and the
  // canvas backing array instead of allocating strings for every history row.
  for (let y = first; y < height; y++) {
    const line = read(buffer.getLine(top + y))
    if (!line) break
    for (let x = 0; x < width; x++) {
      const col = Math.floor(((x + 0.5) * cols) / width)
      if (!line.getCell(col, cell)) continue
      if (cell.getWidth() === 0 && col > 0) line.getCell(col - 1, cell)
      let color
      if (cell.isInverse() || !cell.isBgDefault()) {
        if (!cell.isInverse()) color = cell.isBgRGB() ? cell.getBgColor() : ansi[cell.getBgColor()]
      } else if (cell.getCode() <= 32 || cell.isInvisible()) continue
      color ??= cell.isFgRGB()
        ? cell.getFgColor()
        : cell.isFgPalette()
          ? ansi[cell.getFgColor()]
          : foreground
      const i = (y * width + x) * 4
      data[i] = color >>> 16
      data[i + 1] = (color >>> 8) & 255
      data[i + 2] = color & 255
      data[i + 3] = 255
    }
  }
}

function minimap(term, host, canvas, enabled) {
  let timer,
    image,
    offset = 0,
    top = 0,
    dirty = 0,
    scrolled = false,
    follow = false
  function paint() {
    timer = 0
    const b = term.buffer.active
    // GTK hides the preview over a full-screen program but keeps its gutter,
    // so the program is not resized (terminal_minimap.rs).
    canvas.hidden = !enabled() || b.type === 'alternate'
    if (canvas.hidden || !canvas.clientWidth || !host.clientHeight) {
      image = null
      return
    }
    const height = host.clientHeight
    const width = Math.round(canvas.clientWidth * host.ownerDocument.defaultView.devicePixelRatio)
    const ctx = canvas.getContext('2d')
    if (!image || width !== image.width || height !== image.height) {
      canvas.style.height = height + 'px'
      canvas.width = width
      canvas.height = height
      image = ctx.createImageData(width, height)
      dirty = 0
    }
    const next = windowTop(b, height, term.rows, offset, follow)
    offset = b.type === 'alternate' ? 0 : Math.max(0, b.length - height - next)
    follow = false
    if (dirty !== Infinity || next !== top) {
      // Progress bars and prompts update the live grid only. A scroll can
      // recycle history even when the buffer has reached its size limit.
      const first = scrolled || next !== top ? 0 : Math.max(0, dirty - next)
      top = next
      if (first < height) raster(image, b, top, term.cols, term.options.theme, first)
      dirty = Infinity
    }
    scrolled = false
    ctx.putImageData(image, 0, 0)
    // Without scrollback there is nothing to locate (terminal_minimap.rs).
    if (b.length <= term.rows) return
    const page = Math.min(term.rows, height)
    const pos = b.viewportY - top
    ctx.fillStyle = term.options.theme.foreground
    ctx.globalAlpha = pos < 0 || pos + page > height ? 0.08 : 0.24
    ctx.fillRect(0, Math.min(height - page, Math.max(0, pos)), width, page)
    ctx.globalAlpha = 1
  }
  function schedule() {
    if (!timer) timer = setTimeout(paint, 200)
  }
  function refresh() {
    dirty = 0
    schedule()
  }
  const writes = term.onWriteParsed(() => {
    dirty = Math.min(dirty, term.buffer.active.baseY)
    schedule()
  })
  const buffers = term.buffer.onBufferChange(refresh)
  const scrolls = term.onScroll(() => {
    scrolled = true
    follow = true
    schedule()
  })
  canvas.onwheel = (e) => {
    const b = term.buffer.active
    if (b.type === 'alternate' || !e.deltaY) return
    e.preventDefault()
    const max = Math.max(0, b.length - canvas.height)
    offset = Math.max(0, Math.min(max, offset - Math.sign(e.deltaY) * 25))
    follow = false
    schedule()
  }
  canvas.onpointerdown = (e) => {
    if (term.buffer.active.type === 'alternate') return
    canvas.setPointerCapture(e.pointerId)
    const scroll = (ev) => {
      const row = ev.clientY - canvas.getBoundingClientRect().top
      const last = Math.max(0, term.buffer.active.length - term.rows)
      term.scrollToLine(Math.min(last, Math.max(0, Math.round(top + row - term.rows / 2))))
    }
    scroll(e)
    term.focus()
    canvas.onpointermove = scroll
    canvas.onlostpointercapture = () => {
      canvas.onpointermove = null
    }
  }
  return {
    refresh,
    dispose() {
      clearTimeout(timer)
      writes.dispose()
      buffers.dispose()
      scrolls.dispose()
      canvas.onpointerdown =
        canvas.onpointermove =
        canvas.onlostpointercapture =
        canvas.onwheel =
          null
      image = null
    },
  }
}
module.exports = { minimap, raster, windowTop }
