// SPDX-License-Identifier: GPL-3.0-or-later
import { composing } from '../accelerators.cjs'
import React, { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { SearchAddon } from '@xterm/addon-search'
import { outputMatch, outputScanner } from '../scrollback.cjs'
import { Tool } from './icons'
import { getSession, focusTerminal } from './terminal'

export function FindBar({ id, close }) {
  // Each terminal keeps its last search, as in GTK.
  const last = getSession(id)?.find
  const [text, setText] = useState(last?.text ?? '')
  const [match, setMatch] = useState(last?.match ?? false)
  const [regex, setRegex] = useState(last?.regex ?? false)
  const [invalid, setInvalid] = useState(false)
  const input = useRef()
  const addon = useRef()
  function search(back = false, incremental = false) {
    if (!addon.current) return
    try {
      const options = { caseSensitive: match, regex, incremental }
      if (regex) new RegExp(text, 'u')
      if (!text) addon.current.clearDecorations()
      else if (back) addon.current.findPrevious(text, options)
      else addon.current.findNext(text, options)
      setInvalid(false)
    } catch {
      addon.current.clearDecorations()
      setInvalid(true)
    }
  }
  useLayoutEffect(() => {
    const session = getSession(id)
    if (!session) return
    // A terminal can be detached and reopened. Register a single addon.
    if (!session.search) {
      session.search = new SearchAddon()
      session.term.loadAddon(session.search)
    }
    addon.current = session.search
    input.current.focus()
    input.current.select()
    return () => {
      if (getSession(id)) session.search.clearDecorations()
    }
  }, [id])
  const opened = useRef(false)
  useEffect(() => {
    // Reopening keeps the scroll position until the user searches.
    if (!opened.current) {
      opened.current = true
      return
    }
    const session = getSession(id)
    if (session) session.find = { text, match, regex }
    const timer = setTimeout(() => search(false, true), 100)
    return () => clearTimeout(timer)
  }, [text, match, regex])
  const dismiss = () => {
    close()
    focusTerminal(id)
  }
  return (
    <div
      role="search"
      className="find-bar row"
      onKeyDown={(e) => {
        if (composing(e)) return
        if (e.key === 'Escape') {
          e.preventDefault()
          dismiss()
        }
        if (e.key === 'Enter' && e.target === input.current) {
          e.preventDefault()
          search(e.shiftKey)
        }
      }}
    >
      <input
        ref={input}
        aria-label="Find in terminal"
        aria-invalid={invalid}
        placeholder="Find in terminal…"
        value={text}
        onChange={(e) => setText(e.target.value)}
      />
      {invalid && <span title="Invalid regular expression">!</span>}
      <button aria-pressed={match} title="Match case" onClick={() => setMatch(!match)}>
        Aa
      </button>
      <button aria-pressed={regex} title="Regular expression" onClick={() => setRegex(!regex)}>
        .*
      </button>
      <Tool name="up" label="Previous match (Shift+Enter)" run={() => search(true)} />
      <Tool name="down" label="Next match (Enter)" run={() => search()} />
      <Tool name="x" label="Close search (Esc)" run={dismiss} />
    </div>
  )
}

const page = 500
export function OutputSearch({ sources, jump, close }) {
  const [query, setQuery] = useState('')
  const [match, setMatch] = useState(false)
  const [version, refresh] = useState(0)
  const [limit, show] = useState(page)
  const [result, publish] = useState({ rows: [], total: 0 })
  const [status, setStatus] = useState('')
  const [selected, select] = useState(0)
  const list = useRef()
  useEffect(() => {
    let timer
    publish({ rows: [], total: 0 })
    select(0)
    if (!query) {
      setStatus('Search retained output in all workspaces in this window')
      return
    }
    setStatus('Searching…')
    const needle = match ? query : query.toLowerCase()
    const matches = outputScanner(needle, match)
    const rows = []
    let surface = 0,
      line = -1,
      total = 0
    // Avoid retaining scrollback copies. Read only a short slice per turn
    // so typing and terminal output stay responsive, even with many tabs.
    function scan() {
      const start = performance.now()
      while (surface < sources.length) {
        const { t, w } = sources[surface]
        const session = getSession(t.id)
        if (session?.restoring) {
          timer = setTimeout(scan, 16)
          return
        }
        const b = session?.term.buffer.active
        if (b) {
          if (line === -1) line = b.length - 1
          while (line >= 0) {
            if (matches(b, line)) {
              total++
              if (rows.length < limit) {
                const hit = outputMatch(b, line, needle, match)
                if (hit) rows.push({ id: t.id, line, ...hit, source: w.name + ' / ' + t.title })
              }
            }
            line--
            if (line >= 0 && line % 64 === 0 && performance.now() - start >= 5) {
              timer = setTimeout(scan, 0)
              return
            }
          }
        }
        surface++
        line = -1
      }
      publish({ rows, total })
      setStatus(total + ' matching lines in ' + sources.length + ' terminals')
    }
    timer = setTimeout(scan, 120)
    return () => clearTimeout(timer)
  }, [query, match, version, limit, sources])
  function open(row) {
    if (!row) return
    const term = getSession(row.id)?.term
    if (!term) return setStatus('This tab is no longer available. Refresh the search.')
    const hit = outputMatch(term.buffer.active, row.line, match ? query : query.toLowerCase(), match)
    if (hit?.text !== row.text || hit.end !== row.end)
      return setStatus('This output is no longer searchable. Refresh the search.')
    close()
    jump(row.id)
    term.scrollToLine(Math.max(0, row.line - Math.floor(term.rows / 2)))
    term.selectLines(row.line, row.end)
  }
  return (
    <>
      <div className="row">
        <input
          type="text"
          placeholder="Search terminal output…"
          aria-label="Search terminal output"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value)
            show(page)
          }}
          onKeyDown={(e) => {
            if (composing(e) || !result.rows.length) return
            if (e.key === 'Enter') {
              e.preventDefault()
              open(result.rows[selected])
              return
            }
            if (!['ArrowDown', 'ArrowUp'].includes(e.key)) return
            e.preventDefault()
            const n =
              (selected + (e.key === 'ArrowUp' ? -1 : 1) + result.rows.length) % result.rows.length
            select(n)
            list.current.children[n].scrollIntoView({ block: 'nearest' })
          }}
        />
        <label>
          <input type="checkbox" checked={match} onChange={(e) => setMatch(e.target.checked)} />
          Match case
        </label>
        <Tool label="Search current output again" name="reset" run={() => refresh(version + 1)} />
      </div>
      <small role="status">{status}</small>
      <div className="output-list" ref={list}>
        {result.rows.map((row, i) => (
          <button
            key={row.id + ':' + row.line}
            className={i === selected ? 'highlight' : ''}
            onClick={() => open(row)}
          >
            <small>{row.source}</small>
            <span>{row.text}</span>
          </button>
        ))}
      </div>
      {result.total > limit && (
        <button onClick={() => show(limit + page)}>Show more results</button>
      )}
    </>
  )
}
