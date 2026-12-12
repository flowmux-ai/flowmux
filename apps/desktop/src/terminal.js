// SPDX-License-Identifier: GPL-3.0-or-later
import { Terminal } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import { WebglAddon } from '@xterm/addon-webgl'
import '@xterm/xterm/css/xterm.css'

const { send } = window.flowmux
const sessions = new Map()
let accelerated = 0
let webglAvailable = true
let notify = () => {}
export const onNotice = (fn) => {
  notify = fn
}
export const getSession = (id) => sessions.get(id)
export const focusTerminal = (id) => sessions.get(id)?.term.focus()

function make(id) {
  const term = new Terminal({
    cols: 100,
    rows: 30,
    scrollback: 5000,
    fontSize: 14,
    fontFamily: '"JetBrains Mono Variable","Noto Sans KR Variable",monospace',
    cursorBlink: true,
    theme: {
      background: '#282c34',
      foreground: '#e7e9ee',
      cursor: '#f1efde',
      selectionBackground: '#535b6d',
      green: '#98c379',
      blue: '#61afef',
      cyan: '#56b6c2',
      red: '#e06c75',
    },
  })
  const fit = new FitAddon()
  term.loadAddon(fit)
  const el = document.createElement('div')
  el.className = 'terminal'
  term.onResize(({ cols, rows }) => send({ op: 'resize', id, cols, rows }))
  // A slow shell must not lose chunks of a paste, or block other terminals.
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
  term.onData((data) => {
    pending += data
    flush()
  })
  let pendingTitle, latestTitle
  term.onTitleChange((title) => {
    latestTitle = title.slice(0, 512)
    if (pendingTitle) return
    pendingTitle = setTimeout(() => {
      pendingTitle = null
      if (sessions.has(id)) send({ op: 'titleSignal', id, title: latestTitle })
    }, 150)
  })
  term.onBell(() => notify(id, 'Bell'))
  term.parser.registerOscHandler(9, (message) => {
    notify(id, message.slice(0, 300))
    return true
  })
  term.parser.registerOscHandler(777, (message) => {
    if (message.startsWith('notify;')) notify(id, message.slice(7, 307).replace(';', ' · '))
    return true
  })
  term.attachCustomKeyEventHandler((e) => {
    if (e.type !== 'keydown') return true
    const key = e.key.toLowerCase()
    if ((e.ctrlKey && e.shiftKey) || e.metaKey) {
      if (key === 'c' && term.hasSelection()) {
        window.flowmux.copy(term.getSelection())
        e.preventDefault()
        return false
      }
      if (key === 'v') {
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
    written() {
      inflight--
      flush()
    },
  }
  sessions.set(id, state)
  return state
}
export function syncSessions(pids) {
  for (const [id, s] of sessions)
    if (!Object.hasOwn(pids, id)) {
      s.detach?.()
      s.term.dispose()
      sessions.delete(id)
    }
  for (const id of Object.keys(pids)) if (!sessions.has(id)) make(id)
}
export function receive({ id, bytes, written, fixture }) {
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
    addon.dispose()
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
    canvas.hidden = buffer.type === 'alternate'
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
      if (!host.clientWidth || !host.clientHeight) return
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
  }
  s.detach = detach
  return detach
}
