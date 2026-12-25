// SPDX-License-Identifier: GPL-3.0-or-later
import { composing } from '../accelerators.cjs'
import React, { useRef, useState, useLayoutEffect, useImperativeHandle } from 'react'
import { PAGE, railIndices, excerpt, firstLine, failed, clampWidth } from '../chat-navigation.cjs'
import { Icon } from './icons'
import './chat-navigation.css'

const tone = (turn) => (turn.pending ? 'waiting' : failed(turn) ? 'failed' : '')
function navigate(event, container, search) {
  if (composing(event) || !['ArrowUp', 'ArrowDown', 'Home', 'End'].includes(event.key)) return
  const items = Array.from(container.querySelectorAll('button'))
  if (!items.length) return
  const i = items.indexOf(event.target)
  if (i < 0 && event.key !== 'ArrowDown') return
  event.preventDefault()
  event.stopPropagation()
  if (i === 0 && event.key === 'ArrowUp' && search) return search.focus()
  const index =
    event.key === 'Home'
      ? 0
      : event.key === 'End'
        ? items.length - 1
        : i + (event.key === 'ArrowUp' ? -1 : 1)
  items[index]?.focus()
}

export function Outline({ turns, messages, navigation }) {
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState('')
  const anchor = useRef(),
    entry = useRef(),
    list = useRef()
  function close() {
    setOpen(false)
    anchor.current?.querySelector('button')?.focus({ preventScroll: true })
  }
  useLayoutEffect(() => {
    if (!open) return
    const el = anchor.current,
      doc = el.ownerDocument
    const outside = (e) => {
      if (!el.contains(e.target)) setOpen(false)
    }
    doc.addEventListener('pointerdown', outside, true)
    doc.addEventListener('focusin', outside, true)
    entry.current.focus({ preventScroll: true })
    return () => {
      doc.removeEventListener('pointerdown', outside, true)
      doc.removeEventListener('focusin', outside, true)
    }
  }, [open])
  const needle = query.toLowerCase()
  function includes(turn) {
    if (!needle) return true
    for (let i = turn.start; i < turn.end; i++)
      if (messages[i].body.toLowerCase().includes(needle)) return true
    return false
  }
  return (
    <div className="chat-outline" ref={anchor}>
      <button
        type="button"
        className="tool"
        title="Conversation outline"
        aria-label="Conversation outline"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => {
          setQuery('')
          setOpen(!open)
        }}
      >
        <Icon name="list" />
      </button>
      {open && (
        <div
          className="chat-outline-popup"
          role="dialog"
          aria-label="Conversation outline"
          onKeyDown={(e) => {
            if (composing(e)) return
            if (e.key === 'Escape') {
              e.preventDefault()
              e.stopPropagation()
              close()
            } else if (e.key === 'Enter' && e.target === entry.current) {
              e.preventDefault()
              list.current.querySelector('button')?.click()
            } else navigate(e, list.current, entry.current)
          }}
        >
          <input
            ref={entry}
            type="search"
            value={query}
            placeholder="Search the conversation"
            aria-label="Search the conversation"
            onChange={(e) => setQuery(e.target.value)}
          />
          <div ref={list} className="chat-outline-list">
            {turns.map(
              (turn, i) =>
                includes(turn) && (
                  <button
                    type="button"
                    className={tone(turn)}
                    key={i}
                    onClick={() => {
                      close()
                      navigation.current.jump(i)
                    }}
                  >
                    {i + 1}. {excerpt(turn, 160)}
                  </button>
                ),
            )}
          </div>
        </div>
      )}
    </div>
  )
}

function Rail({ turns, current, visible, focused, jump }) {
  const [focus, setFocus] = useState(-1)
  const [preview, setPreview] = useState()
  const rail = useRef(),
    tip = useRef()
  const indices = railIndices(turns.length, current, focus)
  const move = useRef()
  move.current = (dy) => {
    const next = current + Math.sign(dy)
    if (next !== current && turns[next]) jump(next)
  }
  useLayoutEffect(() => {
    const el = rail.current
    const wheel = (e) => {
      e.preventDefault()
      move.current(e.deltaY)
    }
    el.addEventListener('wheel', wheel, { passive: false })
    return () => el.removeEventListener('wheel', wheel)
  }, [])
  useLayoutEffect(() => {
    const mark = rail.current.querySelector(focus >= 0 ? ':focus' : '.current')
    const track = rail.current.parentElement
    if (!mark || !track.offsetWidth) return
    const top = mark.getBoundingClientRect().top - track.getBoundingClientRect().top
    if (top < 0) track.scrollTop += top
    else if (top + mark.offsetHeight > track.clientHeight)
      track.scrollTop += top + mark.offsetHeight - track.clientHeight
  }, [current, focus, turns.length])
  useLayoutEffect(() => {
    const el = tip.current,
      button = preview?.button
    if (!el || !button?.isConnected) return
    const box = el.parentElement.getBoundingClientRect(),
      pos = button.getBoundingClientRect()
    el.style.top =
      Math.max(
        0,
        Math.min(
          box.height - el.offsetHeight,
          pos.top - box.top + (pos.height - el.offsetHeight) / 2,
        ),
      ) + 'px'
  }, [preview])
  return (
    <>
      <div className="chat-rail-track">
        <div
          className="chat-rail"
          ref={rail}
          role="group"
          aria-label="Messages"
          onKeyDown={(e) => navigate(e, rail.current)}
          onBlur={(e) => {
            if (!e.currentTarget.contains(e.relatedTarget)) setFocus(-1)
          }}
        >
          {indices.map((i, n) => {
            const turn = turns[i],
              gap = i - (indices[n - 1] ?? -1) - 1
            const label = gap + ' ' + (gap === 1 ? 'message' : 'messages') + ' not shown'
            return (
              <React.Fragment key={i}>
                {gap > 0 && (
                  <span className="chat-rail-gap" title={label} aria-label={label}>
                    ⋮
                  </span>
                )}
                <button
                  type="button"
                  data-index={i}
                  aria-label={'Message ' + (i + 1) + ' · ' + turn.status + ' · ' + firstLine(turn)}
                  aria-current={current === i ? 'true' : undefined}
                  className={[
                    tone(turn),
                    current === i ? 'current' : '',
                    i >= visible[0] && i <= visible[1] ? 'in-view' : '',
                    focused === i ? 'turn-focused' : '',
                  ].join(' ')}
                  onFocus={() => setFocus(i)}
                  onMouseEnter={(e) => setPreview({ button: e.currentTarget, turn })}
                  onMouseLeave={() => setPreview(null)}
                  onClick={() => {
                    setPreview(null)
                    jump(i)
                  }}
                >
                  <span />
                </button>
              </React.Fragment>
            )
          })}
        </div>
      </div>
      {preview && turns.includes(preview.turn) && preview.button.isConnected && (
        <div ref={tip} className="chat-rail-preview" role="tooltip">
          {excerpt(preview.turn, 300)}
        </div>
      )}
    </>
  )
}

// A new branch or restored conversation gets a new message array and its own position.
const reading = new WeakMap()
export function Transcript({
  navigation,
  turns,
  messages,
  match,
  query,
  occurrence,
  renderRow,
  renderTime,
  partial,
  onContextMenu,
  onKeyDown,
  children,
}) {
  const [resume] = useState(() => reading.get(messages))
  const scroll = useRef(),
    follow = useRef(!resume),
    stage = useRef(),
    history = useRef(),
    target = useRef(),
    pending = useRef(),
    lastScroll = useRef(0),
    timer = useRef()
  const [first, showFrom] = useState(resume?.first ?? null)
  const [active, select] = useState(resume?.at ?? -1)
  const [focused, focus] = useState(-1)
  const [visible, setVisible] = useState([-1, -1])
  const [unread, mark] = useState(!!resume && resume.last !== messages.at(-1))
  const [latest, showLatest] = useState(!!resume)
  const end = turns.length - 1
  const page = Math.max(0, turns.length - PAGE)
  const firstIndex =
    first == null
      ? page
      : Math.max(
          0,
          turns.findIndex((t) => t.question === first),
        )
  const selected = turns.findIndex((t) => t.question === target.current)
  const current = follow.current
    ? end
    : selected >= 0
      ? selected
      : Math.min(end, Math.max(firstIndex, active))
  const previousLast = useRef(messages.at(-1))
  const findTurn = (index) => turns.findIndex((t) => t.start <= index && t.end > index)
  const anchor = match == null ? -1 : findTurn(match)
  const start = anchor >= 0 ? Math.min(firstIndex, anchor) : firstIndex
  function measure() {
    const el = scroll.current
    if (!el?.clientHeight) return
    const top = el.scrollTop,
      bottom = top + el.clientHeight
    let at = start,
      from = -1,
      to = -1
    for (const row of history.current.children) {
      if (row.dataset.turn === undefined) continue
      const y = row.offsetTop,
        index = Number(row.dataset.turn)
      if (y <= top + 8) at = index
      if (y >= bottom) break
      if (y + row.offsetHeight > top) {
        if (from < 0) from = index
        to = index
      }
    }
    if (follow.current) reading.delete(messages)
    else {
      if (!target.current) select(at)
      const row = history.current.querySelector('[data-turn="' + at + '"]')
      if (row) reading.set(messages, {
        first: turns[start].question,
        at,
        offset: top - row.offsetTop,
        last: reading.get(messages)?.last ?? messages.at(-1),
      })
    }
    setVisible((old) => (old[0] === from && old[1] === to ? old : [from, to]))
  }
  function position(top) {
    const el = scroll.current
    el.scrollTop = top
    lastScroll.current = el.scrollTop
    measure()
  }
  function toLatest() {
    target.current = null
    pending.current = null
    follow.current = true
    showFrom(null)
    showLatest(false)
    mark(false)
    position(scroll.current.scrollHeight)
  }
  function jump(index, reveal = index) {
    const t = turns[index]
    if (!t) return
    follow.current = false
    target.current = t.question
    showFrom(turns[Math.min(start, reveal)].question)
    showLatest(true)
    select(index)
    const row = history.current.querySelector('[data-turn="' + index + '"]')
    if (row && reveal >= start) position(row.offsetTop)
    else pending.current = t.question
    if (t.pending) stage.current.parentElement.querySelector('.chat-approval')?.scrollTo(0, 0)
  }
  useImperativeHandle(navigation, () => ({ jump, toLatest }))
  function scrolled() {
    const el = scroll.current
    if (!el.clientHeight) return
    const previous = lastScroll.current
    if (el.scrollTop === previous) return
    lastScroll.current = el.scrollTop
    target.current = null
    const distance = el.scrollHeight - el.clientHeight - el.scrollTop
    follow.current = distance < 0.5 || (el.scrollTop > previous && distance < 8)
    if (follow.current) mark(false)
    else if (first == null) showFrom(turns[start]?.question)
    showLatest(!follow.current)
    stage.current.classList.add('scrolling')
    clearTimeout(timer.current)
    timer.current = setTimeout(() => stage.current?.classList.remove('scrolling'), 1200)
    measure()
  }
  const refresh = useRef()
  refresh.current = () => {
    if (follow.current) position(scroll.current.scrollHeight)
    else measure()
  }
  useLayoutEffect(() => {
    const root = stage.current.parentElement
    function resize() {
      const width = root.clientWidth
      if (!width) return
      root.classList.toggle('chat-narrow', width < 512)
      const value = clampWidth(width) - 16 + 'px'
      if (root.style.getPropertyValue('--composer-width') !== value)
        root.style.setProperty('--composer-width', value)
      refresh.current()
    }
    resize()
    if (resume) {
      const row = history.current.querySelector('[data-turn="' + resume.at + '"]')
      if (row) position(row.offsetTop + resume.offset)
    }
    const observer = new root.ownerDocument.defaultView.ResizeObserver(resize)
    for (const el of [root, history.current, scroll.current]) observer.observe(el)
    return () => {
      observer.disconnect()
      clearTimeout(timer.current)
    }
  }, [])
  useLayoutEffect(() => {
    if (!turns.length) {
      target.current = null
      showFrom(null)
      follow.current = true
      showLatest(false)
      mark(false)
    }
    if (pending.current) {
      const index = turns.findIndex((t) => t.question === pending.current)
      const row = history.current.querySelector('[data-turn="' + index + '"]')
      if (row) position(row.offsetTop)
      pending.current = null
    } else if (follow.current) {
      target.current = null
      showLatest(false)
      mark(false)
      position(scroll.current.scrollHeight)
    } else {
      if (messages.at(-1) !== previousLast.current) mark(true)
      measure()
    }
    previousLast.current = messages.at(-1)
  }, [turns, start, partial])
  useLayoutEffect(() => {
    if (match == null) return
    const row = history.current.querySelector('[data-row="' + match + '"]')
    if (!row) return
    follow.current = false
    target.current = turns[anchor]?.question
    showFrom(turns[start]?.question)
    showLatest(true)
    select(anchor)
    position(row.offsetTop + Math.min(0, (row.offsetHeight - scroll.current.clientHeight) / 2))
    const body = row.querySelector('.chat-message')
    if (!body || !query) return
    const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT)
    let remaining = occurrence
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (node.parentElement.closest('button:not(.chat-link)')) continue
      const text = node.data.toLowerCase()
      for (let at = text.indexOf(query); at >= 0; at = text.indexOf(query, at + query.length)) {
        if (remaining-- > 0) continue
        // A detached chat has its own document and highlight registry.
        const { CSS, Highlight } = row.ownerDocument.defaultView
        const range = row.ownerDocument.createRange()
        range.setStart(node, Math.min(at, node.length))
        range.setEnd(node, Math.min(at + query.length, node.length))
        const marks = CSS.highlights.get('chat-hit') || new Highlight()
        marks.add(range)
        CSS.highlights.set('chat-hit', marks)
        const box = scroll.current.getBoundingClientRect()
        position(scroll.current.scrollTop + range.getBoundingClientRect().top - box.top - box.height / 2)
        return () => marks.delete(range)
      }
    }
  }, [match, anchor, occurrence, query])
  // Moving the rail or scrolling should not rebuild every message and its tool details.
  const content = React.useMemo(() => {
    const draw = (a, b) => {
      const rows = []
      for (let i = a; i < b; i++) rows.push(renderRow(messages[i], i))
      return rows
    }
    return (
      <>
        {!start && draw(0, turns[0]?.start ?? messages.length)}
        {turns.slice(start).map((t, n) => (
          <div className="chat-turn" data-turn={start + n} key={t.start}>
            {draw(t.start, t.end)}
            {start + n === end && partial && <div className="reply">{partial}</div>}
            {renderTime(t, start + n === end)}
          </div>
        ))}
      </>
    )
  }, [renderRow, renderTime, messages, turns, start, end, partial])
  return (
    <div className="chat-stage" ref={stage}>
      <div className="chat-history">
        <div
          ref={scroll}
          className="transcript"
          tabIndex={0}
          aria-label="Conversation"
          onScroll={scrolled}
          onContextMenu={onContextMenu}
          onKeyDown={onKeyDown}
          onFocus={(e) => focus(Number(e.target.closest('[data-turn]')?.dataset.turn ?? -1))}
          onBlur={() => focus(-1)}
        >
          <div ref={history} className="chat-history-rows">
            {start > 0 && (
              <button
                className="chat-earlier"
                onClick={() => jump(start, Math.max(0, start - PAGE))}
              >
                Show earlier messages
              </button>
            )}
            {content}
          </div>
        </div>
        {children}
        {latest && (
          <button
            className="chat-latest"
            aria-label="Jump to latest"
            title="Jump to latest"
            onClick={toLatest}
          >
            <Icon name="down" />
            {unread && 'New messages'}
          </button>
        )}
      </div>
      {turns.length > 0 && (
        <Rail turns={turns} current={current} visible={visible} focused={focused} jump={jump} />
      )}
    </div>
  )
}
