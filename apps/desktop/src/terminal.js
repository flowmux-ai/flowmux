// SPDX-License-Identifier: GPL-3.0-or-later
import { palette } from './themes'
import { lineText, restore } from '../scrollback.cjs'
import { shortcut } from './options'
import { Terminal } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import { WebglAddon, setBlinkInterval } from '@xterm/addon-webgl'
import '@xterm/xterm/css/xterm.css'

const { send } = window.flowmux
const sessions = new Map()
let accelerated = 0
let webglAvailable = true
let options = {}
let blinkMs = 530
setBlinkInterval(blinkMs)
function setBlinkCycle(el) {
  el.style.setProperty('--cursor-cycle', 2 * blinkMs + 'ms')
}
let notify = () => {}
export const notice = (id, message) => notify(id, message)
const style = () => {
  return {
    fontSize: Math.min(96, Math.max(4, Number(options.font_size) || 14)),
    fontFamily:
      options.font_family || '"JetBrains Mono Variable","Noto Sans KR Variable",monospace',
    cursorBlink: options.cursor_blink !== false,
    scrollSensitivity: Math.max(
      0.5,
      Math.min(5, Number(options.terminal_wheel_scroll_multiplier) || 1),
    ),
    scrollback: Math.max(1000, Math.min(1000000, Number(options.scrollback_lines) || 5000)),
    minimumContrastRatio: 4.5,
    theme: palette(options),
  }
}
export function configure(value) {
  const before = JSON.stringify(style())
  options = value
  const ms = Number.isInteger(value.cursor_blink_interval_ms)
    ? Math.max(100, Math.min(2000, value.cursor_blink_interval_ms))
    : 530
  const changed = blinkMs !== ms
  const restyle = JSON.stringify(style()) !== before
  if (!changed && !restyle) return
  blinkMs = ms
  setBlinkInterval(ms)
  for (const s of sessions.values()) {
    if (changed) {
      setBlinkCycle(s.el)
      // Restart an already running interval through the public xterm option.
      if (s.term.options.cursorBlink && value.cursor_blink !== false) {
        s.term.options.cursorBlink = false
        s.term.options.cursorBlink = true
      }
    }
    if (!restyle) continue
    Object.assign(s.term.options, style())
    if (s.el.isConnected) s.fit.fit()
  }
}
export function snapshot() {
  const saved = {}
  if (options.restore_terminal_scrollback === false) return saved
  let total = 0
  for (const [id, s] of sessions) {
    const buffer = s.term.buffer.normal,
      cell = buffer.getNullCell(),
      lines = []
    let size = 0
    for (let i = buffer.length - 1; i >= 0; i--) {
      const line = lineText(buffer.getLine(i), s.term.cols, cell)
      const bytes = 4 * (line.length + 2) + 2 * (line.match(/\x1b/g)?.length || 0)
      if (size + bytes > 262144 || total + size + bytes > 8388608) break
      size += bytes
      lines.push(line)
    }
    total += size
    saved[id] = { version: 2, text: lines.reverse().join('\r\n').trimEnd() }
  }
  return saved
}
export const onNotice = (fn) => {
  notify = fn
}
export const getSession = (id) => sessions.get(id)
export const focusTerminal = (id) => sessions.get(id)?.term.focus()

function make(id) {
  const term = new Terminal({
    cols: 100,
    rows: 30,
    ...style(),
  })
  const fit = new FitAddon()
  term.loadAddon(fit)
  const el = document.createElement('div')
  el.className = 'terminal'
  setBlinkCycle(el)
  term.onResize(({ cols, rows }) => send({ op: 'resize', id, cols, rows }))
  // A slow shell must not lose chunks of a paste, or block other terminals.
  let replaying = false
  let pending = '',
    inflight = 0
  const flush = () => {
    while (pending && inflight < 8) {
      let end = Math.min(2048, pending.length)
      if (end < pending.length && /[\uD800-\uDBFF]/.test(pending[end - 1])) end--
      send({ op: 'input', id, data: pending.slice(0, end) })
      inflight++
      pending = pending.slice(end)
    }
  }
  let running = false
  function command(active) {
    if (active === running) return
    running = active
    window.dispatchEvent(new CustomEvent('shell-state', { detail: { id, running } }))
  }
  function input(data) {
    if (data.endsWith('\r')) command(true)
    pending += data
    flush()
  }
  term.onData((data) => {
    if (!replaying) input(data)
  })
  let pendingTitle, latestTitle
  term.onTitleChange((title) => {
    if (replaying) return
    latestTitle = title.slice(0, 512)
    if (pendingTitle) return
    pendingTitle = setTimeout(() => {
      pendingTitle = null
      if (sessions.has(id)) send({ op: 'titleSignal', id, title: latestTitle })
    }, 150)
  })
  term.onBell(() => !replaying && notify(id, 'Bell'))
  const directory = (cwd) => {
    if (replaying) return
    command(false)
    if (cwd && cwd.length < 4096) send({ op: 'directory', id, cwd })
  }
  term.parser.registerOscHandler(7, (message) => {
    try {
      const u = new URL(message)
      if (u.protocol === 'file:' && !u.host) directory(decodeURIComponent(u.pathname))
    } catch {}
    return true
  })
  term.parser.registerOscHandler(133, (message) => {
    if (!replaying && 'ACD'.includes(message[0])) command(message[0] === 'C')
    return true
  })
  term.parser.registerOscHandler(9, (message) => {
    if (message.startsWith('9;')) {
      directory(message.slice(2).replace(/^"|"$/g, ''))
      return true
    }
    if (!replaying) notify(id, message.slice(0, 300))
    return true
  })
  term.parser.registerOscHandler(777, (message) => {
    if (!replaying && message.startsWith('notify;'))
      notify(id, message.slice(7, 307).replace(';', ' · '))
    return true
  })
  term.attachCustomKeyEventHandler((e) => {
    if (e.type !== 'keydown') return true
    const key = shortcut(e, options)
    if (!e.isComposing) {
      if (key === 'copy' && term.hasSelection()) {
        window.flowmux.copy(term.getSelection())
        e.preventDefault()
        return false
      }
      if (key === 'paste') {
        e.preventDefault()
        window.flowmux.paste()
        return false
      }
    }
    return true
  })
  const state = {
    term,
    fit,
    el,
    opened: false,
    input,
    replay(bytes) {
      // xterm may respond to terminal queries while parsing. Historical
      // output must never write back to a shell or trigger notifications.
      replaying = true
      term.write(bytes, () => {
        replaying = false
      })
    },
    written() {
      inflight--
      flush()
    },
  }
  sessions.set(id, state)
  return state
}
export function syncSessions(pids, history = {}) {
  for (const [id, s] of sessions)
    if (!Object.hasOwn(pids, id)) {
      s.detach?.()
      s.term.dispose()
      sessions.delete(id)
    }
  for (const id of Object.keys(pids))
    if (!sessions.has(id)) {
      const s = make(id)
      if (history[id] && options.restore_terminal_scrollback !== false) {
        // ConPTY opens with ED 2 and cursor home. Move the restored lines
        // into scrollback before it redraws the entire visible console.
        const text = restore(history[id])
        if (text)
          s.term.write(
            text +
              (window.flowmux.platform === 'win32'
                ? '\r\n'.repeat(s.term.rows) + '\x1b[H'
                : '\r\n'),
          )
      }
    }
}
export function terminalRequest({ id, keys, request }) {
  const s = sessions.get(id)
  const reply = (text, failure) => send({ op: 'terminalResult', request, text, failure })
  if (!s) return reply(null, 'Terminal closed')
  if (keys !== undefined) {
    s.input(keys)
    return reply()
  }
  // Serialize behind xterm's pending writes. A hidden terminal exposes the
  // live grid even if the user previously scrolled up in that tab.
  s.term.write('', () => {
    if (sessions.get(id) !== s) return reply(null, 'Terminal closed')
    const buffer = s.term.buffer.active
    const first = s.el.isConnected ? buffer.viewportY : buffer.baseY
    let text = ''
    for (let row = first; row < first + s.term.rows; row++) {
      const line = buffer.getLine(row)
      if (!line) break
      text += line.translateToString(true) + '\n'
      if (text.length > 512 * 1024) return reply(null, 'Terminal screen too large')
    }
    reply(text)
  })
}
export function receive({ id, bytes, written, fixture, replay }) {
  if (replay) return sessions.get(id)?.replay(bytes)
  if (written) return sessions.get(written)?.written()
  const term = sessions.get(id)?.term
  term?.write(bytes, () => {
    if (!fixture) send({ op: 'ack', id })
    else if (fixture === 'last')
      document.documentElement.dataset.rows = String(term.buffer.active.length - term.rows)
  })
}

// Keep the parser, scroll position and input handlers across panel remounts.
// Never create an extra PTY when moving a tab or toggling zoom.
export function mount(id, host, canvas) {
  const s = sessions.get(id)
  if (!s) return
  const { term, el, fit } = s
  s.detach?.()
  const changingWindows = el.ownerDocument !== host.ownerDocument
  host.prepend(el)
  if (!s.opened || changingWindows) {
    term.open(el)
    s.opened = true
  }
  let gpu
  const release = () => {
    if (!gpu) return
    const addon = gpu
    gpu = null
    accelerated--
    // Disposing the xterm addon removes its canvas and listeners, but
    // Chromium can retain the context and backing buffers until a later GC.
    // Only release this terminal's existing WebGL canvas, never the link
    // overlay, minimap or other panes. A remount gets a fresh addon.
    const surface = el.querySelector('.xterm-screen > canvas:not(.xterm-link-layer)')
    const gl = surface?.getContext('webgl2')
    addon.dispose()
    if (gl && !gl.isContextLost()) gl.getExtension('WEBGL_lose_context')?.loseContext()
  }
  // WebGL canvases created in the opener do not reliably composite in
  // another native window. Keep the transferable DOM renderer there.
  if (host.ownerDocument === document && webglAvailable && accelerated < 4) {
    try {
      const addon = new WebglAddon()
      term.loadAddon(addon)
      gpu = addon
      accelerated++
      addon.onContextLoss(release)
    } catch {
      // On a blocklisted GPU, keep the DOM renderer for this window.
      webglAvailable = false
      release()
    }
  }
  const view = host.ownerDocument.defaultView
  let frame, timer
  const paint = () => {
    timer = 0
    const buffer = term.buffer.active
    canvas.hidden = buffer.type === 'alternate' || options.terminal_minimap_enabled === false
    if (canvas.hidden) return
    const h = (canvas.height = host.clientHeight)
    const c = canvas.getContext('2d')
    c.clearRect(0, 0, 40, h)
    const step = Math.max(1, Math.ceil(buffer.length / h))
    c.fillStyle = '#c5c9d3'
    for (let y = 0; y < h && y * step < buffer.length; y++) {
      const line = buffer.getLine(y * step)?.translateToString(true)
      if (line) c.fillRect(0, y, Math.ceil((line.length * 40) / term.cols), 1)
    }
    c.fillStyle = '#becaf02b'
    c.fillRect(0, buffer.viewportY / step, 40, Math.max(2, term.rows / step))
  }
  const dirty = () => {
    if (!timer) timer = setTimeout(paint, 200)
  }
  const resize = () => {
    view.cancelAnimationFrame(frame)
    frame = view.requestAnimationFrame(() => {
      if (s.detach !== detach || !host.clientWidth || !host.clientHeight) return
      fit.fit()
      if (changingWindows) term.refresh(0, term.rows - 1)
      dirty()
    })
  }
  const observer = new view.ResizeObserver(resize)
  observer.observe(host)
  const events = [term.onWriteParsed(dirty), term.onScroll(dirty)]
  canvas.onpointerdown = (e) => {
    canvas.setPointerCapture(e.pointerId)
    const scroll = (ev) => {
      const b = term.buffer.active
      const offset = ev.clientY - canvas.getBoundingClientRect().top
      term.scrollToLine(
        Math.max(0, Math.round(offset * Math.ceil(b.length / canvas.height) - term.rows / 2)),
      )
    }
    scroll(e)
    canvas.onpointermove = scroll
    canvas.onlostpointercapture = () => (canvas.onpointermove = null)
  }
  resize()
  const detach = () => {
    if (s.detach !== detach) return
    s.detach = null
    observer.disconnect()
    view.cancelAnimationFrame(frame)
    clearTimeout(timer)
    for (const e of events) e.dispose()
    release()
    el.remove()
    canvas.onpointerdown = null
  }
  s.detach = detach
  return detach
}
