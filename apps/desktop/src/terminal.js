// SPDX-License-Identifier: GPL-3.0-or-later
import { composing } from '../accelerators.cjs'
import { palette } from './themes'
import { lineText, restore, displayedCodexSession, historyBudget, historyTail, rowsBeforePrompt } from '../scrollback.cjs'
import { compactHistory, rowReader } from '../compact.cjs'
import { composeOnce } from '../ime.cjs'
import { agyComposer, agyPermission } from '../agy-permission.cjs'
import { minimap } from '../minimap.cjs'
import { terminalFont, terminalPixels } from '../display.cjs'
import { osc99 } from '../notifications.cjs'
import { oscDirectory, oscStatus } from '../osc-directory.cjs'
import { shortcut } from './options'
import { Terminal } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import { terminalLinks, terminalPaths, pathCandidates } from '../terminal-links.cjs'
import { WebglAddon, setBlinkInterval } from '@xterm/addon-webgl'
import '@xterm/xterm/css/xterm.css'

const { send, service } = window.flowmux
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
export const notice = (id, message, detail, level) => notify(id, message, detail, level)
const wheelSpeed = () =>
  Math.max(0.5, Math.min(5, Number(options.terminal_wheel_scroll_multiplier) || 1))
const style = () => {
  const fontSize = terminalPixels(options.font_size, options.zoom_percent, window.flowmux.platform)
  return {
    fontSize,
    fontFamily: terminalFont(options.font_family, window.flowmux.platform),
    // At 11 pt Chromium gives Linux DejaVu Mono 17 px rows, VTE gives it 18.
    lineHeight:
      window.flowmux.platform === 'linux' && !options.font_family && fontSize === terminalPixels(11)
        ? 18 / 17
        : 1,
    cursorBlink: options.cursor_blink !== false,
    scrollSensitivity: wheelSpeed(),
    scrollback: Math.max(1000, Math.min(1000000, Number(options.scrollback_lines) || 5000)),
    minimumContrastRatio: 4.5,
    // Expose rows to assistive technology, as VTE does, only while one is
    // active: this mode lets keys bubble and announces every printed character.
    screenReaderMode: options.screen_reader === true,
    theme: palette(options),
  }
}
export function configure(value) {
  const before = style()
  const enableAgy = value.agy_cli_auto_allow === true && options.agy_cli_auto_allow !== true
  const changedMap =
    options.terminal_minimap_enabled !== value.terminal_minimap_enabled ||
    options.terminal_minimap_width !== value.terminal_minimap_width
  options = value
  if (enableAgy) for (const s of sessions.values()) s.checkAgy?.()
  const ms = Number.isInteger(value.cursor_blink_interval_ms)
    ? Math.max(100, Math.min(2000, value.cursor_blink_interval_ms))
    : 530
  const changed = blinkMs !== ms
  const updates = style()
  // Reassigning an unchanged theme resets application colors set via OSC.
  if (JSON.stringify(updates.theme) === JSON.stringify(before.theme)) delete updates.theme
  for (const key of Object.keys(updates)) if (updates[key] === before[key]) delete updates[key]
  const restyle = Object.keys(updates).length > 0
  if (!changed && !restyle && !changedMap) return
  const resize = 'fontSize' in updates || 'fontFamily' in updates || 'lineHeight' in updates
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
    if (changedMap || restyle) s.map?.refresh()
    if (!restyle) continue
    Object.assign(s.term.options, updates)
    if (resize && s.el.isConnected) s.fit()
  }
}
// The newest rows of a terminal that fit in the limit, for a later terminal to show.
function savedRows(s, read, limit) {
  const buffer = s.term.buffer.normal
  const cell = buffer.getNullCell()
  const { text, size } = historyTail(
    s.typed ? buffer.length : rowsBeforePrompt(buffer, read),
    (i) => lineText(read(buffer.getLine(i)), s.term.cols, cell),
    limit,
  )
  return { size, saved: { version: 2, text: text.trimEnd() } }
}
export function snapshot() {
  const saved = {}
  if (options.restore_terminal_scrollback === false) return saved
  const allocate = historyBudget(sessions.size)
  const read = rowReader()
  let size = 0
  const ordered = [...sessions].sort(
    (a, b) => a[1].term.buffer.normal.length - b[1].term.buffer.normal.length,
  )
  for (const [id, s] of ordered) {
    const tail = savedRows(s, read, allocate(size))
    size = tail.size
    saved[id] = tail.saved
  }
  return saved
}
export const onNotice = (fn) => {
  notify = fn
}
export const getSession = (id) => sessions.get(id)
const probeInterval = 300
// A hook owns the state but can omit the current action or the end of a turn.
// No polling, no scrollback, and at most one sample per 300 ms of output.
export function observeAgent({ presence: id, pid, name, status_source: source, status }) {
  const s = sessions.get(id)
  if (!s) return
  const agy = name === 'antigravity'
  if (!agy || s.agyGuard?.pid !== pid) s.agyGuard = null
  s.reportScreen = source !== 'hook' || status === 'working'
  const probe = s.reportScreen || (agy && status === 'blocked') ? pid : undefined
  // A hook can clear what the unchanged screen already showed.
  if (s.probe === probe) return s.resample?.()
  s.stopProbe?.()
  if (!probe) return
  s.probe = probe
  let timer, last
  const sample = () => {
    timer = null
    if (agy && options.agy_cli_auto_allow === true && s.liveOutput && !s.parsing) {
      const prompt = agyPermission(s.term)
      if (prompt && prompt !== s.answeredAgy) {
        s.answeredAgy = prompt
        s.agyGuard = { pid, until: performance.now() + probeInterval }
        send({ op: 'agyAllowOnce', id, pid })
      }
    }
    if (!s.reportScreen) return
    const b = s.term.buffer.active
    const rows = []
    for (let i = b.baseY + s.term.rows - 1; i >= b.baseY && rows.length < 24; i--) {
      // The core recognizer uses indentation to exclude an editable composer.
      const line = b.getLine(i)?.translateToString(true)
      if (line?.trim()) rows.push(line.slice(0, 640).toWellFormed())
    }
    const text = rows.reverse().join('\n')
    if (text === last) return
    last = text
    send({ op: 'agentScreen', id, pid, text })
  }
  const schedule = () => {
    if (!s.reportScreen && options.agy_cli_auto_allow !== true) return
    // agy can briefly restore the composer between identical requests within one sample.
    if (s.answeredAgy && s.liveOutput && !s.parsing && agyComposer(s.term)) s.answeredAgy = undefined
    if (!timer) timer = setTimeout(sample, probeInterval)
  }
  const listener = s.term.onWriteParsed(schedule)
  if (agy) s.checkAgy = schedule
  s.resample = () => {
    last = undefined
    schedule()
  }
  s.stopProbe = () => {
    clearTimeout(timer)
    listener.dispose()
    s.stopProbe = s.resample = s.checkAgy = null
    s.answeredAgy = undefined
    s.probe = undefined
  }
  schedule()
}
export const focusTerminal = (id) => sessions.get(id)?.term.focus()

// As VTE does, drop control characters from pasted text. A hidden ESC[201~
// would end bracketed paste, and the text after it would run as if typed.
function paste(term, text) {
  term.paste(text.replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/g, ''))
}
export function dropText(id, text) {
  const term = sessions.get(id)?.term
  if (!term || !text) return
  term.focus()
  paste(term, text)
}

// macOS can report Control-click as a secondary click.
const linkButton = (e) =>
  e.button === 0 || (window.flowmux.platform === 'darwin' && e.button === 2 && e.ctrlKey)

function wheelHandler(term) {
  const notch = 120
  let remainder = 0
  let previous
  return (e) => {
    if (!e.bubbles || !e.deltaY) return
    // Chromium can coalesce wheel ticks or split one tick across pixel events.
    const units = e.deltaMode === WheelEvent.DOM_DELTA_PIXEL
      ? Math.abs(e.wheelDeltaY)
      : e.deltaMode === WheelEvent.DOM_DELTA_LINE ? Math.abs(e.deltaY) * notch : notch
    const speed = wheelSpeed()
    const app = term.buffer.active.type === 'alternate' || term.modes.mouseTrackingMode !== 'none'
    const wholeTicks = units && units % notch === 0
    const sensitivity = !app && wholeTicks ? speed : 1
    if (term.options.scrollSensitivity !== sensitivity) term.options.scrollSensitivity = sensitivity
    if (!app || !units || e.shiftKey || (speed === 1 && (units === notch || !wholeTicks))) {
      remainder = 0
      return
    }
    // xterm 6 emits at most one arrow or mouse report per event. Let it encode
    // each whole tick at the original coordinates, bypassing the scrollback view.
    e.preventDefault()
    e.stopPropagation()
    const deltaY = Math.sign(e.deltaY)
    if (speed !== previous || remainder * deltaY < 0) remainder = 0
    previous = speed
    // Bound synchronous PTY writes from a single unusually large event.
    remainder += deltaY * Math.min(32 * notch, units * speed)
    while (Math.abs(remainder) >= notch) {
      remainder -= deltaY * notch
      term.element.dispatchEvent(
        new WheelEvent('wheel', {
          clientX: e.clientX,
          clientY: e.clientY,
          ctrlKey: e.ctrlKey,
          altKey: e.altKey,
          metaKey: e.metaKey,
          deltaY,
          deltaMode: WheelEvent.DOM_DELTA_LINE,
        }),
      )
    }
  }
}

// A single xterm range also underlines and activates the padding between TUI lines.
function underlineSegments(term, segments) {
  const screen = term.element.querySelector('.xterm-screen')
  const marks = []
  for (const { start, end } of segments) {
    for (let y = start.y; y <= end.y; y++) {
      const row = y - term.buffer.active.viewportY
      if (row < 1 || row > term.rows) continue
      const mark = screen.ownerDocument.createElement('span')
      const left = y === start.y ? start.x - 1 : 0
      const right = y === end.y ? end.x : term.cols
      mark.className = 'terminal-file-underline'
      mark.style.left = (100 * left / term.cols) + '%'
      mark.style.width = (100 * (right - left) / term.cols) + '%'
      mark.style.bottom = (100 * (term.rows - row) / term.rows) + '%'
      screen.append(mark)
      marks.push(mark)
    }
  }
  return marks
}

function make(id) {
  function activate(event, url) {
    if (!linkButton(event) || state.linkExternal == null) return
    send({ op: 'terminalLink', id, url, external: state.linkExternal })
    state.linkExternal = null
  }
  const term = new Terminal({
    cols: 100,
    rows: 30,
    linkHandler: { activate },
    ...style(),
  })
  term.registerLinkProvider({
    provideLinks: (y, done) => done(terminalLinks(term.buffer.active, y, activate)),
  })
  // xterm caches the row and calls hover only for the token under the pointer.
  // Web links stay synchronous and a mouse sweep never stats an entire listing.
  function fileLink(path) {
    let timer, target, repaint, marks
    function current({ text, range }) {
      const { x, y } = path.range.start
      const buffer = term.buffer.active
      const word = terminalPaths(buffer, y).find(p => p.range.start.x === x && p.range.start.y === y)
      return word && pathCandidates(buffer, word).some(p => p.text === text &&
        p.range.start.y === range.start.y && p.range.end.y === range.end.y &&
        p.range.start.x === range.start.x && p.range.end.x === range.end.x)
    }
    const link = {
      text: path.text,
      range: path.fragmentRange || path.range,
      decorations: { underline: false, pointerCursor: false },
      hover() {
        const request = setTimeout(async () => {
          const choices = pathCandidates(term.buffer.active, path)
          const paths = choices.map(p => p.text)
          const files = await service({ op: 'terminalFiles', id, paths }).catch(() => [])
          const index = files.findIndex(Boolean)
          if (timer !== request || index < 0 || sessions.get(id) !== state || !current(choices[index])) return
          target = { ...choices[index], file: files[index] }
          if (target.segments) marks = underlineSegments(term, target.segments)
          else {
            link.range = target.range
            link.decorations.underline = true
          }
          link.decorations.pointerCursor = true
          // xterm 6 only invalidates a link when a repaint covers its entire range.
          const { start, end } = target.range
          if (start.y !== end.y) repaint = term.onRender(rows => {
            const top = term.buffer.active.viewportY + 1
            if (rows.end + top < start.y || rows.start + top > end.y || current(target)) return
            link.decorations.underline = false
            link.decorations.pointerCursor = false
            link.leave()
          })
        }, 25)
        timer = request
      },
      leave() {
        clearTimeout(timer)
        repaint?.dispose()
        marks?.forEach(mark => mark.remove())
        timer = undefined
        target = undefined
        link.range = path.fragmentRange || path.range
        link.decorations = { underline: false, pointerCursor: false }
      },
      activate(event) {
        if (!target || !linkButton(event) || state.linkExternal == null || !current(target)) return
        send({ op: 'terminalFile', id, text: target.text, file: target.file, external: state.linkExternal })
        state.linkExternal = null
      },
    }
    return link
  }
  term.registerLinkProvider({
    provideLinks: (y, done) => done(terminalPaths(term.buffer.active, y).map(fileLink)),
  })
  const fit = new FitAddon()
  term.loadAddon(fit)
  const el = document.createElement('div')
  el.className = 'terminal'
  el.addEventListener('wheel', wheelHandler(term), { capture: true, passive: false })
  // Every paste, from a key, a menu or the middle button, arrives as this event.
  el.addEventListener(
    'paste',
    (e) => {
      if (!e.clipboardData) return
      e.preventDefault()
      e.stopPropagation()
      paste(term, e.clipboardData.getData('text/plain'))
    },
    true,
  )
  // A TUI can repaint the selected cells. Copy the text the user selected, as GTK does.
  let selected = ''
  term.onSelectionChange(() => {
    selected = term.getSelection()
  })
  el.addEventListener('mousedown', (e) => e.button === 0 && (selected = ''), true)
  el.addEventListener(
    'copy',
    (e) => {
      if (!term.hasSelection()) return
      e.preventDefault()
      e.stopPropagation()
      e.clipboardData.setData('text/plain', state.selection())
    },
    true,
  )
  setBlinkCycle(el)
  term.onResize(({ cols, rows }) => send({ op: 'resize', id, cols, rows }))
  // A slow shell must not lose chunks of a paste, or block other terminals.
  let replaying = false
  const pending = []
  let inflight = 0
  const flush = () => {
    while (pending.length && inflight < 8) {
      const { data, binary } = pending[0]
      let end = Math.min(2048, data.length)
      if (end < data.length && /[\uD800-\uDBFF]/.test(data[end - 1])) end--
      send({ op: 'input', id, data: data.slice(0, end), binary })
      inflight++
      if (end === data.length) pending.shift()
      else pending[0].data = data.slice(end)
    }
  }
  let running = false
  function command(active) {
    if (active === running) return
    running = active
    window.dispatchEvent(new CustomEvent('shell-state', { detail: { id, running } }))
  }
  function input(data, accepted, binary = false) {
    if (term.options.disableStdin) return accepted?.(null, 'Terminal closed')
    if ((state.checkAgy || state.agyGuard) && options.agy_cli_auto_allow === true) {
      if (data === '1' || data === '\r' || data === '1\r') {
        // agy can restore a draft before the user's confirmation reaches the PTY.
        if (state.agyGuard?.until > performance.now())
          return accepted?.(null, 'Antigravity permission already answered')
        const menu = agyPermission(term)
        if (menu) state.answeredAgy = menu
      }
      if (!data.startsWith('\x1b')) state.agyGuard = null
    }
    state.liveOutput = false
    if (data.endsWith('\r') && !data.endsWith('\x1b\r')) command(true)
    // Unfinished input after the last Enter or Ctrl+C. Escape sequences are keys and replies.
    if (!data.startsWith('\x1b')) state.typed = !/[\r\x03]$/.test(data)
    const last = pending.at(-1)
    if (last?.binary === binary) last.data += data
    else if (data) pending.push({ data, binary })
    // Acknowledge queued CLI input before Enter can close the last shell and its IPC endpoint.
    accepted?.()
    flush()
  }
  // xterm emits onKey after committing IME text, immediately before onData.
  // Keep the GTK Shift+Enter sequence together without rewriting pasted CRs.
  let insertNewline = false
  term.onKey(({ key, domEvent: e }) => {
    insertNewline =
      key === '\r' && e.key === 'Enter' && e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey
  })
  term.onData((data) => {
    const newline = insertNewline && data === '\r'
    insertNewline = false
    if (!replaying) input(newline ? '\x1b\r' : data)
  })
  term.onBinary((data) => {
    if (!replaying) input(data, undefined, true)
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
  term.onBell(() => !replaying && notify(id, '', undefined, 'bell'))
  const directory = (cwd, host) => {
    if (replaying) return
    command(false)
    if (cwd && cwd.length < 4096) send({ op: 'directory', id, cwd, host })
  }
  term.parser.registerOscHandler(7, (message) => {
    const value = oscDirectory(message, window.flowmux.platform)
    if (value) directory(value.cwd, value.host)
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
    if (oscStatus(message)) return true
    if (!replaying) notify(id, message.slice(0, 300))
    return true
  })
  term.parser.registerOscHandler(99, (message) => {
    if (!replaying) notify(id, osc99(message).slice(0, 300))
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
    if (!composing(e)) {
      if (key === 'copy' && term.hasSelection()) {
        window.flowmux.copy(state.selection())
        e.preventDefault()
        return false
      }
      if (key === 'paste') {
        e.preventDefault()
        window.flowmux.paste()
        return false
      }
      // Shells print ';2D' for the modified arrows. GTK sent the plain ones.
      const arrow = { ArrowLeft: '\x1b[D', ArrowRight: '\x1b[C' }[e.key]
      if (arrow && !key && e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey) {
        e.preventDefault()
        term.input(arrow)
        return false
      }
    }
    return true
  })
  let redraw = false
  const state = {
    term,
    fit() {
      // FitAddon.fit clears every DOM row before the next animation frame.
      const size = fit.proposeDimensions()
      if (!size || !Number.isFinite(size.cols) || !Number.isFinite(size.rows)) return
      if (term.cols !== size.cols || term.rows !== size.rows) term.resize(size.cols, size.rows)
    },
    el,
    selection: () => (term.hasSelection() ? selected || term.getSelection() : ''),
    opened: false,
    fitted: false,
    input,
    compact() {
      if (state.detach) return
      state.stopCompaction?.()
      state.stopCompaction = compactHistory(term)
    },
    // A full-screen program's earlier drawing may be cut from the replay.
    // A size change makes it redraw, as tmux does on attach. Wait for the
    // first fit so the program sees its real size, and restore it later:
    // a program reading the size on SIGWINCH misses an instant round trip.
    redraw() {
      if (!redraw || !state.fitted) return
      redraw = false
      if (term.rows < 2) return
      send({ op: 'resize', id, cols: term.cols, rows: term.rows - 1 })
      setTimeout(() => {
        if (sessions.get(id) === state) send({ op: 'resize', id, cols: term.cols, rows: term.rows })
      }, 100)
    },
    replay(bytes) {
      // xterm may respond to terminal queries while parsing. Historical
      // output must never write back to a shell or trigger notifications.
      replaying = true
      term.write(bytes, () => {
        replaying = false
        redraw = term.buffer.active.type === 'alternate'
        state.redraw()
      })
    },
    written() {
      if (!inflight) return
      inflight--
      flush()
    },
  }
  state.compact()
  sessions.set(id, state)
  return state
}
export function syncSessions(pids, history = {}, exited = {}, ssh = {}) {
  const offline = (id) => ssh?.[id] && !Object.hasOwn(pids, id)
  for (const [id, s] of sessions)
    // Keep exit diagnostics read-only until close or a fresh SSH process.
    if (Object.hasOwn(exited, id) || offline(id)) {
      s.stopProbe?.()
      s.term.options.disableStdin = true
    } else if (!Object.hasOwn(pids, id) || s.term.options.disableStdin) {
      // A reconnected SSH tab keeps its earlier output.
      if (Object.hasOwn(pids, id))
        history = { ...history, [id]: savedRows(s, rowReader(), historyBudget(1)(0)).saved }
      s.stopProbe?.()
      s.detach?.()
      s.stopCompaction()
      s.term.dispose()
      sessions.delete(id)
    }
  const ids = Object.keys(pids)
  if (options.restore_terminal_scrollback !== false)
    ids.push(...Object.keys(history).filter(offline))
  for (const id of ids)
    if (!sessions.has(id)) {
      const s = make(id)
      if (offline(id)) s.term.options.disableStdin = true
      if (history[id] && options.restore_terminal_scrollback !== false) {
        // ConPTY opens with ED 2 and cursor home. Move the restored lines
        // into scrollback before it redraws the entire visible console.
        const text = restore(history[id])
        if (text) {
          s.restoring = true
          s.term.write(
            text +
              (window.flowmux.platform === 'win32'
                ? '\r\n'.repeat(s.term.rows) + '\x1b[H'
                : '\r\n'),
            () => {
              s.restoring = false
            },
          )
        }
      }
    }
  // Nothing local identifies an agent on the remote side of a connected tab.
  for (const [id, s] of sessions)
    if (ssh?.[id] && Object.hasOwn(pids, id) && !s.probe)
      observeAgent({ presence: id, pid: pids[id], status_source: 'screen' })
}
function readGrid(s, joinWrapped = false) {
  const buffer = s.term.buffer.active
  const first = s.el.isConnected ? buffer.viewportY : buffer.baseY
  let text = ''
  for (let row = first; row < first + s.term.rows; row++) {
    const line = buffer.getLine(row)
    if (!line) break
    const wraps = joinWrapped && row + 1 < first + s.term.rows && buffer.getLine(row + 1)?.isWrapped
    text += line.translateToString(!wraps) + (wraps ? '' : '\n')
    if (text.length > 512 * 1024) return null
  }
  return text
}
export function visibleCodexSession(id, document) {
  const s = sessions.get(id)
  if (!s?.el.isConnected || s.el.ownerDocument !== document || !s.el.getClientRects().length) return
  return displayedCodexSession(readGrid(s, true) || '')
}
// GTK's empty agent prompt: a bare prompt mark, or Codex's placeholder.
const emptyAgentPrompt = (agent, line, column) =>
  ['›', '❯', '>'].includes(line.trim()) ||
  (/^codex$/i.test(agent) && column === 2 && line.trim() === '› Ask Codex to do anything')
// Paste a request into an agent's empty prompt and submit it, as GTK does.
export function pasteToAgent(id, agent, text) {
  const s = sessions.get(id)
  if (!s) return Promise.reject(Error('This agent terminal is no longer available.'))
  return new Promise((resolve, reject) =>
    s.term.write('', () => {
      if (sessions.get(id) !== s)
        return reject(Error('This agent terminal is no longer available.'))
      const buffer = s.term.buffer.active
      const line = buffer.getLine(buffer.baseY + buffer.cursorY)?.translateToString(true) || ''
      if (!emptyAgentPrompt(agent, line, buffer.cursorX))
        return reject(
          Error(
            'The agent already has input, or its prompt is not ready. Clear or submit that input, then send again. Your feedback is saved.',
          ),
        )
      paste(s.term, text)
      s.input('\r')
      resolve()
    }),
  )
}
export function terminalRequest({ id, keys, request }) {
  const s = sessions.get(id)
  const reply = (text, failure) => send({ op: 'terminalResult', request, text, failure })
  if (!s) return reply(null, 'Terminal closed')
  if (keys !== undefined) return s.input(keys, reply)
  // Serialize behind xterm's pending writes. A hidden terminal exposes the
  // live grid even if the user previously scrolled up in that tab.
  s.term.write('', () => {
    if (sessions.get(id) !== s) return reply(null, 'Terminal closed')
    const text = readGrid(s)
    if (text === null) return reply(null, 'Terminal screen too large')
    reply(text)
  })
}
export function receive({ id, bytes, written, fixture, replay }) {
  if (written) return sessions.get(written)?.written()
  const s = sessions.get(id)
  if (!s) return
  s.liveOutput = !replay && !fixture
  if (replay) return s.replay(bytes)
  // Only the last queued frame may describe the program waiting for input.
  s.parsing = bytes
  s.term.write(bytes, () => {
    if (s.parsing === bytes) s.parsing = null
    if (!fixture) send({ op: 'ack', id })
    else if (fixture === 'last')
      document.documentElement.dataset.rows = String(s.term.buffer.active.length - s.term.rows)
  })
}

// Keep the parser, scroll position and input handlers across panel remounts.
// Never create an extra PTY when moving a tab or toggling zoom.
export function mount(id, host, canvas) {
  const s = sessions.get(id)
  if (!s) return
  const { term, el, fit } = s
  s.detach?.()
  s.stopCompaction()
  s.stopCompaction = compactHistory(term, true)
  const changingWindows = el.ownerDocument !== host.ownerDocument
  host.prepend(el)
  if (!s.opened || changingWindows) {
    // xterm reserves its next paint with the old window's animation frame.
    // A window covered by the new one gets no frames, so the moved terminal
    // would never repaint. Drop that frame before open() switches windows.
    const moved = s.opened && changingWindows
    if (moved) term._core?._renderService?._renderDebouncer?.dispose()
    term.open(el)
    if (!s.opened) {
      // Moving a terminal reuses xterm's composition helper and input handlers.
      composeOnce(term)
      // Let xterm match the release, but keep Ctrl+click out of selection and mouse-aware TUIs.
      const screen = el.querySelector('.xterm-screen')
      screen.addEventListener('mousedown', (e) => {
        s.linkExternal = null
        const modified = e.ctrlKey || (window.flowmux.platform === 'darwin' && e.metaKey)
        if (!linkButton(e) || !modified || !screen.classList.contains('xterm-cursor-pointer')) return
        s.linkExternal = e.shiftKey
        e.preventDefault()
        e.stopPropagation()
        term.focus()
      })
      // A context menu between the press and release steals xterm's mouseup.
      if (window.flowmux.platform === 'darwin')
        screen.addEventListener('contextmenu', (e) => {
          if (!e.ctrlKey || !screen.classList.contains('xterm-cursor-pointer')) return
          e.preventDefault()
          e.stopPropagation()
        })
    }
    if (moved) term.refresh(0, term.rows - 1)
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
  function accelerate() {
    if (host.ownerDocument !== document || !webglAvailable || accelerated >= 4 || gpu) return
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
  let writes, promotion, hover
  function schedulePromotion() {
    promotion = view.setTimeout(() => {
      // Replacing the renderer invalidates xterm's link between hover and click.
      const link = el.querySelector('.xterm-cursor-pointer')
      if (!link) return promote()
      hover = new MutationObserver(() => {
        if (!link.classList.contains('xterm-cursor-pointer')) promote()
      })
      hover.observe(link, { attributes: true, attributeFilter: ['class'] })
    }, 250)
  }
  function stopPromotion() {
    host.removeEventListener('wheel', promote)
    writes?.dispose()
    hover?.disconnect()
    view.removeEventListener('focus', schedulePromotion)
    view.clearTimeout(promotion)
  }
  function promote() {
    stopPromotion()
    accelerate()
  }
  if (host.ownerDocument === document && webglAvailable) {
    host.addEventListener('wheel', promote, { passive: true })
    if (window.flowmux.platform === 'darwin') {
      // A shell prompt alone doesn't need a Metal-backed canvas.
      let start = -Infinity, count = 0
      writes = term.onWriteParsed(() => {
        const now = performance.now()
        if (now - start > 500) {
          start = now
          count = 0
        }
        // The initial prompt and resize can arrive as several writes in one frame.
        if (++count >= 3 && now - start >= 50) promote()
      })
    } else if (document.hasFocus()) schedulePromotion()
    // The first paint of Electron's hidden startup window can precede show()
    // by seconds. Wait for focus, then skip tabs that are only in transit.
    else view.addEventListener('focus', schedulePromotion, { once: true })
  }
  let frame
  const map = minimap(term, host, canvas, () => options.terminal_minimap_enabled !== false)
  s.map = map
  const resize = () => {
    view.cancelAnimationFrame(frame)
    frame = view.requestAnimationFrame(() => {
      if (s.detach !== detach || !host.clientWidth || !host.clientHeight) return
      // Keep the previous frame until the TUI finishes its synchronized write.
      if (term.modes.synchronizedOutputMode) {
        term.refresh(0, term.rows - 1) // Arm xterm's timeout even if the TUI stops writing.
        return resize()
      }
      fit()
      s.fitted = true
      s.redraw()
      if (changingWindows) term.refresh(0, term.rows - 1)
      map.refresh()
    })
  }
  const observer = new view.ResizeObserver(resize)
  observer.observe(host)
  resize()
  const detach = () => {
    if (s.detach !== detach) return
    s.detach = null
    stopPromotion()
    observer.disconnect()
    view.cancelAnimationFrame(frame)
    map.dispose()
    s.map = null
    release()
    el.remove()
    s.compact()
  }
  s.detach = detach
  return detach
}
