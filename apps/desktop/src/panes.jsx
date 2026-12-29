// SPDX-License-Identifier: GPL-3.0-or-later
import { composing } from '../accelerators.cjs'
import React, { useState, useEffect, useLayoutEffect, useRef } from 'react'
import { beginDrag, endDrag, acceptDrop } from './windows'
import { Browser, Editor, Chat, reviewDrafts, prepareReview } from './surfaces'
import { FindBar } from './search'
import { fileType } from './files'
import { switchTo } from './switching'
import { Icon, Tool } from './icons'
import { mount, focusTerminal, pasteToAgent, dropText } from './terminal'
import {
  files,
  note,
  anchor,
  fingerprint,
  stale,
  prompt,
  refresh,
  settle,
} from '../review-notes.cjs'
const { send } = window.flowmux
export const leaves = (n) => (n.kind === 'leaf' ? [n] : [...leaves(n.first), ...leaves(n.second)])
export const activeTab = (p) => p.content.surfaces.find((t) => t.id === p.content.active)
export const activate = (id) => {
  switchTo({ id })
  send({ op: 'activate', id })
}
export const move = (id, pane, index) => send({ op: 'move', id, pane, index })
// Tabs, agents and workspaces have their own drop targets.
const dragsText = ({ dataTransfer: { types } }) =>
  types.includes('text/plain') &&
  !types.some((type) => type === 'Files' || type.startsWith('application/x-flowmux-'))
function Terminal({ id, menu, suspended }) {
  const ref = useRef(null),
    map = useRef(null)
  useLayoutEffect(
    () => (suspended ? undefined : mount(id, ref.current, map.current)),
    [id, suspended],
  )
  return (
    <div
      className="screen"
      ref={ref}
      onMouseDownCapture={(e) => {
        // Claim the press before a mouse-aware TUI can also paste or open a menu.
        const mac = window.flowmux.platform === 'darwin'
        if (e.button !== 2 && !(mac && e.button === 0 && e.ctrlKey)) return
        // macOS also opens links with Control-click.
        if (mac && e.ctrlKey && e.currentTarget.querySelector('.xterm-screen.xterm-cursor-pointer')) return
        e.preventDefault()
        e.stopPropagation()
        focusTerminal(id)
      }}
      onDragOver={(e) => {
        if (!dragsText(e)) return
        e.preventDefault()
        e.dataTransfer.dropEffect = 'copy'
      }}
      onDrop={(e) => {
        if (dragsText(e)) dropText(id, e.dataTransfer.getData('text/plain'))
      }}
      onContextMenuCapture={window.flowmux.platform === 'win32' ? menu : undefined}
      onContextMenu={window.flowmux.platform === 'win32' ? undefined : menu}
    >
      <canvas width="40" ref={map} className="minimap" aria-hidden="true" />
    </div>
  )
}
// Comments are shared by repository, not keyed by tab ID. Keep the cache
// while a review of this repository is mounted in any desktop window.
const repositories = new Map()
// Each pane returns to the commit and file it last reviewed, as in GTK.
const places = new Map()
function Review({ id, pane, back, ui }) {
  const draft = reviewDrafts.get(id)
  const setDraft = (next) => {
    if (next) reviewDrafts.set(id, next)
    else reviewDrafts.delete(id)
    redraw((n) => n + 1)
  }
  const restored = useRef(draft ? null : places.get(pane))
  const wanted = useRef(restored.current?.path)
  const [history, setHistory] = useState([]),
    [commit, setCommit] = useState((draft || restored.current)?.commit || '')
  const [target, setTarget] = useState(''),
    [, redraw] = useState(0)
  const [revision, bump] = useState(0)
  const [offset, page] = useState(0)
  const [historyState, historyStatus] = useState('')
  useEffect(() => {
    let live = true
    historyStatus('Loading…')
    window.flowmux.service({ op: 'history', id, skip: offset })
      .then(rows => {
        if (!live) return
        setHistory(old => offset ? [...new Set([...old, ...rows])] : rows)
        historyStatus(rows.length === 50 ? 'Load 50 more' : '')
      })
      .catch(() => { if (live) historyStatus('Retry history') })
    return () => { live = false }
  }, [id, offset, revision])
  const [file, setFile] = useState(draft?.file || 0),
    [query, setQuery] = useState('')
  const [result, setResult] = useState(draft?.result || null)
  // Comments belong to the repository and are saved, as in GTK.
  const [saved, setSaved] = useState(null)
  const diff = useRef(null)
  const root = result?.root
  const ready = root && saved?.root === root && !!saved.list && !saved.loading && !saved.error
  const all = ready ? saved.list : []
  const scope = commit || 'WORKING'
  const notes = all.filter((n) => n.scope === scope)
  const [selection, select] = useState(draft?.selection || null),
    [listing, list] = useState(false),
    [status, setStatus] = useState(''),
    [sending, setSending] = useState(false)
  const show = (list, root) => {
    setResult({ files: list, root })
    setFile(Math.max(0, list.findIndex((f) => f.name === wanted.current)))
  }
  useEffect(() => {
    // Keep the diff and line anchors the writer actually saw on tab switches.
    if (reviewDrafts.has(id)) return
    let live = true
    window.flowmux
      .review(id, commit)
      .then((r) => {
        if (!live) return
        const old = restored.current
        restored.current = null
        // The remembered commit belongs to another repository.
        if (old?.commit && (r.error || r.root !== old.root)) return setCommit('')
        if (r.error) setResult({ error: r.error })
        else show(files(r.diff), r.root)
      })
      .catch((err) => {
        if (live) setResult({ error: err.message })
      })
    return () => {
      live = false
    }
  }, [id, revision, commit])
  const current = result?.files?.[file]
  // The history may not list this commit yet, or only on a later page.
  const known = places.get(pane)?.entry
  const entry =
    commit &&
    (history.find((line) => line.startsWith(commit)) ||
      (known?.startsWith(commit) ? known : commit + '\t'))
  useEffect(() => {
    if (current) wanted.current = current.name
    if (root) places.set(pane, { commit, entry, root, path: wanted.current })
  }, [pane, commit, entry, root, current?.name])
  const range = selection && [Math.min(...selection), Math.max(...selection)]
  const save = (next, message) => {
    // Never replace saved comments before they have loaded.
    if (!ready || saved.saving)
      return setStatus('Wait for the comments to finish loading or saving.')
    saved.saving = true
    if (draft) setDraft({ ...draft, saving: true })
    for (const update of saved.views) update()
    return window.flowmux
      .service({ op: 'saveReviewNotes', root, notes: next })
      .then(() => {
        saved.list = next
        if (draft) setDraft(null)
        setStatus(message)
        return true
      })
      .catch((e) => {
        if (draft) setDraft({ ...draft, saving: false })
        setStatus('Could not save comments: ' + e.message)
      })
      .finally(() => {
        saved.saving = false
        if (!saved.views.size) repositories.delete(root)
        for (const update of saved.views) update()
      })
  }
  async function loadComments(cache) {
    if (cache.saving || cache.loading) return
    list(false)
    cache.loading = true
    cache.error = ''
    for (const update of cache.views) update()
    try {
      cache.list = await window.flowmux.service({ op: 'reviewNotes', root: cache.root })
    } catch (e) {
      cache.error = 'Cannot load comments: ' + e.message
    } finally {
      cache.loading = false
      for (const update of cache.views) update()
    }
  }
  useEffect(() => {
    if (!root) return
    if (!repositories.has(root)) repositories.set(root, { root, views: new Set() })
    const cache = repositories.get(root)
    const update = () => redraw((n) => n + 1)
    cache.views.add(update)
    setSaved(cache)
    if (!cache.list) loadComments(cache)
    return () => {
      cache.views.delete(update)
      if (!cache.views.size && !cache.saving) repositories.delete(root)
    }
  }, [root])
  useEffect(() => {
    if (!ready || saved.saving || reviewDrafts.has(id)) return
    // Follow code that moved since the comments were written.
    const next = refresh(saved.list, result.files, scope)
    if (next !== saved.list) save(next, '')
  }, [result, ready])
  function begin(whole) {
    if (draft || !ready || saved.saving) return
    list(false)
    setDraft({ whole, text: '', commit, result, file, selection })
    setStatus('')
  }
  function commitDraft() {
    try {
      if (draft.id) {
        const old = all.find((n) => n.id === draft.id)
        if (!old) throw Error('This comment was deleted. Copy your draft before cancelling.')
        if (!draft.text.trim()) throw Error('Write a review comment first.')
        save(
          all.map((n) => (n === old ? { ...n, text: draft.text.trim() } : n)),
          'Comment saved',
        )
      } else
        save(
          [
            ...all,
            note(crypto.randomUUID(), scope, current, draft.whole ? null : range, draft.text),
          ],
          'Comment saved',
        )
    } catch (e) {
      setStatus(e.message)
    }
  }
  function cancelDraft() {
    if (draft.saving) return
    setDraft(null)
    setStatus('Comment cancelled')
  }
  function hunk(step) {
    if (draft || !current) return
    const at = selection ? selection[1] : -1
    const starts = current.rows.flatMap((row, i) => (row.text.startsWith('@@ ') ? [i + 1] : []))
    const next = step > 0 ? starts.find((i) => i > at) : starts.findLast((i) => i < at)
    if (next === undefined) return
    select([next, next])
    requestAnimationFrame(() =>
      diff.current?.querySelector('.selected')?.scrollIntoView({ block: 'center' }),
    )
  }
  function keys(e) {
    if (composing(e)) return
    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && e.target.tagName === 'TEXTAREA') {
      if (ready && !saved.saving) commitDraft()
    } else if (e.key === 'Escape' && e.target.tagName !== 'INPUT') {
      if (draft) cancelDraft()
      else if (listing) list(false)
      else back()
    } else return
    e.preventDefault()
    e.stopPropagation()
  }
  const view = useRef(null),
    opened = useRef(false)
  useEffect(() => {
    // Keys work as soon as Review opens or a comment closes, as in GTK.
    const el = view.current
    const { activeElement, body } = el.ownerDocument
    const free = !opened.current || activeElement === el || activeElement === body
    opened.current = true
    if (!draft && free && ui.w.focus === pane) (diff.current || el).focus({ preventScroll: true })
  }, [!!current, !!draft])
  function jump(n) {
    const index = result.files.findIndex((f) => f.name === n.path)
    const next = index >= 0 ? index : file
    const lines = n.range && !stale(n, result.files) ? n.range : null
    setQuery('')
    setFile(next)
    select(lines)
    list(false)
    requestAnimationFrame(() => {
      const card = Array.from(diff.current?.querySelectorAll('[data-note]') || []).find(
        (el) => el.dataset.note === n.id,
      )
      if (card) card.scrollIntoView({ block: 'center' })
      else if (lines) diff.current?.querySelector('.selected')?.scrollIntoView({ block: 'center' })
      else diff.current?.scrollTo(0, 0)
    })
    return { file: next, selection: lines }
  }
  function reattach(n) {
    try {
      const at = anchor(current, range)
      save(
        all.map((x) => (x === n ? { ...x, ...at, fingerprint: fingerprint(current.text) } : x)),
        'Comment reattached',
      )
    } catch (e) {
      setStatus(e.message)
    }
  }
  function noteActions(n, changed) {
    if (draft) return null
    return (
      <>
        {changed && (
          <button
            title="Attach to selected lines"
            disabled={saved.saving || !range || current?.name !== n.path}
            onClick={() => reattach(n)}
          >
            Reattach
          </button>
        )}
        <button
          disabled={saved.saving}
          onClick={() => setDraft({ id: n.id, text: n.text, original: n.text, commit, result, ...jump(n) })}
        >
          Edit
        </button>
        <button disabled={saved.saving} onClick={() => save(all.filter((x) => x !== n), 'Comment deleted')}>
          Delete
        </button>
      </>
    )
  }
  const cards = new Map()
  if (current && notes.length) {
    const hash = fingerprint(current.text)
    for (const n of notes) {
      if (n.path !== current.name || draft?.id === n.id) continue
      const changed = n.fingerprint !== hash
      const line = changed || !n.range ? -1 : n.range[1]
      if (!cards.has(line)) cards.set(line, [])
      cards.get(line).push(
        <section className="review-card" key={n.id} data-note={n.id}>
          <small>{changed ? 'Code changed · review this comment' : n.location}</small>
          <p>{n.text}</p>
          <footer className="row">{noteActions(n, changed)}</footer>
        </section>,
      )
    }
  }
  const latest = useRef({})
  latest.current = { ui, commit }
  // As in GTK, quote the diff as it is now and leave out obsolete comments.
  async function send() {
    if (sending) return
    setSending(true)
    try {
      const r = await window.flowmux.review(id, commit)
      if (latest.current.commit !== commit) return
      if (r.error) throw Error(r.error)
      if (r.root !== root)
        throw Error('This tab is now in another repository. Refresh changes before sending.')
      if (reviewDrafts.has(id)) throw Error('Save the comment you are writing before sending.')
      const list = files(r.diff)
      const next = settle(saved.list, list, scope)
      const removed = saved.list.length - next.length
      if (next !== saved.list && !(await save(next, ''))) return
      show(list, root)
      select(null)
      const kept = next.filter((n) => n.scope === scope)
      if (removed && !kept.length)
        return setStatus('Obsolete comments removed. No feedback to send.')
      const body = prompt(root, kept, list)
      const { ui } = latest.current
      const done = (message) =>
        setStatus(message + (removed ? ' · Obsolete comments removed: ' + removed : ''))
      const agent = target.startsWith('term:') && ui.agents.find((x) => 'term:' + x.t.id === target)
      if (target.startsWith('term:')) {
        if (!agent || agent.w !== ui.w)
          throw Error('This agent ended or restarted. Select its current session and try again.')
        if (!['idle', 'done'].includes(agent.agent.status))
          throw Error('This agent is busy or waiting for approval. Send again when it is ready.')
        await pasteToAgent(agent.t.id, agent.agent.name, body)
        done('Feedback sent to agent')
        if (agent.t.id !== id) ui.jump(agent.t.id)
        return
      }
      if (!target) window.flowmux.copy(body)
      else {
        prepareReview(target, body)
        ui.jump(target)
      }
      done(target ? 'Feedback added to the chat draft' : 'Feedback copied')
    } catch (e) {
      setStatus(e.message)
    } finally {
      setSending(false)
    }
  }
  return (
    <div className="review" ref={view} tabIndex={-1} onKeyDown={keys}>
      <div className="row review-head">
        <Tool label="Back to previous tab" name="back" run={back} />
        <strong>Code Review</strong>
        <select
          className="grow"
          aria-label="History"
          disabled={!!draft || saved?.saving}
          title={entry ? entry.replace('\t', '\n') : undefined}
          value={commit}
          onChange={(e) => {
            wanted.current = undefined
            setFile(0)
            select(null)
            setResult(null)
            setCommit(e.target.value)
          }}
        >
          <option value="">Unstaged + Staged</option>
          {(entry && !history.includes(entry) ? [entry, ...history] : history).map((line) => (
            <option key={line} value={line.slice(0, line.indexOf('\t'))}>
              {line.slice(0, 7) + ' ' + line.slice(line.indexOf('\t') + 1)}
            </option>
          ))}
        </select>
        {historyState && <button disabled={historyState === 'Loading…'}
          onClick={() => historyState === 'Retry history' ? bump(n => n + 1) : page(offset + 50)}>
          {historyState}
        </button>}
        <button
          disabled={!!draft || saved?.saving || !ready}
          aria-expanded={listing}
          onClick={() => list(!listing)}
        >
          Comments · {notes.length}
        </button>
        <Tool
          label="Refresh changes"
          name="reset"
          run={() => {
            if (draft || saved?.saving) return
            select(null)
            page(0)
            bump((x) => x + 1)
          }}
        />
      </div>
      {root && saved?.root === root && saved.error && (
        <div className="row" role="alert">
          <span className="grow">{saved.error}</span>
          <button onClick={() => loadComments(saved)}>Reload saved comments</button>
        </div>
      )}
      {listing && ready && (
        <div className="review-list" role="list" aria-label="Comments">
          {notes.map((n) => (
            <div key={n.id} role="listitem">
              <button className="grow" onClick={() => jump(n)}>
                {n.path} · {n.location}
                <small>{n.text.split('\n')[0]}</small>
              </button>
              {noteActions(n, stale(n, result.files))}
            </div>
          ))}
          <button disabled={saved.saving} onClick={() => loadComments(saved)}>Reload saved comments</button>
          <button
            disabled={!notes.length || saved.saving}
            onClick={() =>
              save(
                all.filter((x) => x.scope !== scope),
                'All comments removed',
              )
            }
          >
            Remove all comments
          </button>
        </div>
      )}
      {result?.files?.length ? (
        <div className="review-body">
          <div className="file-list">
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Filter files"
            />
            {result.files.map(
              (x, i) =>
                x.name.toLowerCase().includes(query.toLowerCase()) && (
                  <button
                    key={i}
                    disabled={!!draft}
                    className={i === file ? 'highlight' : ''}
                    onClick={() => {
                      setFile(i)
                      select(null)
                    }}
                  >
                    <span className="file-status-letter">{x.status}</span> {x.name}
                    {notes.some((n) => n.path === x.name) ? ' ●' : ''}
                  </button>
                ),
            )}
          </div>
          <pre
            ref={diff}
            className="diff"
            tabIndex={0}
            aria-label="Diff with old and new line numbers"
            onKeyDown={(e) => {
              if (e.ctrlKey || e.metaKey || e.altKey || composing(e)) return
              if (e.key === 'c' && range) begin(false)
              else if (e.key === 'n') hunk(1)
              else if (e.key === 'p') hunk(-1)
              else return
              e.preventDefault()
            }}
          >
            {cards.get(-1)}
            {current?.rows.map((row, i) => (
              <React.Fragment key={i}>
                <div
                  className={
                    (row.text[0] === '+' && row.new
                      ? 'add'
                      : row.text[0] === '-' && row.old
                        ? 'del'
                        : '') + (range && i >= range[0] && i <= range[1] ? ' selected' : '')
                  }
                  onClick={(e) =>
                    !draft && select(e.shiftKey && selection ? [selection[0], i] : [i, i])
                  }
                >
                  <span className="ln">{row.old ?? ''}</span>
                  <span className="ln">{row.new ?? ''}</span>
                  {row.text || ' '}
                </div>
                {cards.get(i)}
              </React.Fragment>
            ))}
          </pre>
        </div>
      ) : (
        <p>{result?.error || (!result ? 'Loading…' : 'No changes')}</p>
      )}
      {current && (
        <div className="row review-notes">
          {draft ? (
            <>
              <textarea
                autoFocus
                className="comment grow"
                placeholder={
                  draft.whole ? 'Comment on the whole file' : 'Comment on selected lines'
                }
                aria-label="Review comment"
                disabled={draft.saving}
                value={draft.text}
                onChange={(e) => setDraft({ ...draft, text: e.target.value })}
              />
              {status && <span role="status">{status}</span>}
              <button disabled={!ready || saved.saving || !draft.text.trim()} onClick={commitDraft}>
                {draft.id ? 'Save comment' : 'Add comment'}
              </button>
              <button disabled={draft.saving} onClick={cancelDraft}>
                Cancel
              </button>
            </>
          ) : (
            <>
              <button
                disabled={!ready || saved.saving || !range}
                title="Comment on selected lines (C)"
                onClick={() => begin(false)}
              >
                Line comment
              </button>
              <button disabled={!ready || saved.saving} title="Comment on whole file" onClick={() => begin(true)}>
                File comment
              </button>
              <span className="grow" role="status">
                {status}
              </span>
              <select
                aria-label="Send to"
                value={target}
                onChange={(e) => setTarget(e.target.value)}
              >
                <option value="">Copy feedback</option>
                {ui.chats.map(({ w, t }) => (
                  <option key={t.id} value={t.id}>
                    {w.name} · {t.title}
                  </option>
                ))}
                {ui.agents
                  .filter((x) => x.t.kind.type === 'terminal' && x.w === ui.w)
                  .map(({ t, agent }) => (
                    <option key={t.id} value={'term:' + t.id}>
                      {agent.name} · {t.title}
                    </option>
                  ))}
              </select>
              <button disabled={!notes.length || sending} onClick={send}>
                Send · {notes.length}
              </button>
            </>
          )}
        </div>
      )}
    </div>
  )
}
function Split({ node, ui }) {
  const horizontal = node.direction === 'vertical'
  const ref = useRef(null)
  const prop = horizontal ? 'width' : 'height'
  const [drag, setDrag] = useState(null)
  const clamp = (box, ratio) => {
    const min = Math.min(0.45, (horizontal ? 130 : 85) / box[prop])
    return Math.max(min, Math.min(1 - min, ratio))
  }
  function start(e) {
    const handle = e.currentTarget
    handle.setPointerCapture(e.pointerId)
    const box = ref.current.getBoundingClientRect()
    let ratio = node.ratio
    handle.onpointermove = (event) => {
      const offset = horizontal ? event.clientX - box.x : event.clientY - box.y
      ratio = clamp(box, offset / box[prop])
      setDrag(ratio)
    }
    handle.onlostpointercapture = () => {
      handle.onpointermove = null
      send({ op: 'ratio', pane: node.id, ratio })
      setDrag(null)
    }
  }
  // As gtk::Paned, the arrow keys move a focused handle.
  function key(e) {
    const [back, forward] = horizontal ? ['ArrowLeft', 'ArrowRight'] : ['ArrowUp', 'ArrowDown']
    const step = { [back]: -0.05, [forward]: 0.05, Home: -1, End: 1 }[e.key]
    if (!step || e.altKey || e.ctrlKey || e.metaKey) return
    e.preventDefault()
    const ratio = clamp(ref.current.getBoundingClientRect(), node.ratio + step)
    if (ratio !== node.ratio) send({ op: 'ratio', pane: node.id, ratio })
  }
  return (
    <div ref={ref} className={'split ' + node.direction}>
      <div className="split-first" style={{ flexBasis: (drag ?? node.ratio) * 100 + '%' }}>
        <Tree node={node.first} ui={ui} />
      </div>
      <div
        role="separator"
        className="divider"
        tabIndex={0}
        aria-label="Resize panes"
        aria-orientation={node.direction}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.round((drag ?? node.ratio) * 100)}
        onPointerDown={start}
        onKeyDown={key}
      />
      <Tree node={node.second} ui={ui} />
    </div>
  )
}
export function Tree({ node, ui }) {
  return node.kind === 'leaf' ? <Pane pane={node} ui={ui} /> : <Split node={node} ui={ui} />
}
const compactTools = [
  'Toggle Pane Zoom',
  'Split Right',
  'Split Down',
  'Add Tab',
  'Add Chat',
  'Add Browser Tab',
]
const tabType = 'application/x-flowmux-tab'
const agentType = 'application/x-flowmux-agent'

// Match GTK's three drop regions. The tab strip always reorders, even
// when its pointer is over the right half of the pane.
function zone(e) {
  const r = e.currentTarget.getBoundingClientRect()
  if (e.clientY - r.top >= r.height / 2) return 'horizontal'
  return e.clientX - r.left >= r.width / 2 ? 'vertical' : 'tab'
}
function Pane({ pane: p, ui }) {
  const root = useRef(null)
  const tab = activeTab(p)
  const focusTab = useRef(null)
  const document = ui.document
  const selected = ui.w.focus === p.id
  const tools = ui.tools(p)
  const review = ui.reviews.has(tab.id)
  // Moving a live iframe in the DOM reloads it. Keep the pair in stable
  // order even when the user reorders the tab strip.
  const editors = !review && (tab.kind.type === 'editor' || ui.recentEditor)
    ? p.content.surfaces.filter(t => t.kind.type === 'editor' && (t === tab || t.id === ui.recentEditor))
      .sort((a, b) => a.id.localeCompare(b.id))
    : []
  function more(e) {
    const compact = root.current.clientWidth <= 245
    ui.menu(e, [
      ...(compact ? tools.map(([, , run], i) => [compactTools[i], run]) : []),
      ['Code Review', () => ui.toggleReview(p)],
      ['Close Pane', () => ui.closePane(p)],
    ])
  }
  useLayoutEffect(() => {
    root.current
      .querySelector('.tab.is-active')
      ?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
    if (focusTab.current === tab.id) {
      focusTab.current = null
      root.current.querySelector('.tab.is-active [role=tab]')?.focus()
      return
    }
    if (selected && !review && !ui.popup && ui.find !== tab.id) focusTerminal(tab.id)
  }, [selected, tab.id, review, ui.popup])
  const [preview, setPreview] = useState(null)
  function drag(e, at) {
    if (e.dataTransfer.types.includes(agentType)) at = 'tab'
    else if (![tabType, fileType].some((type) => e.dataTransfer.types.includes(type))) return
    e.preventDefault()
    e.stopPropagation()
    e.dataTransfer.dropEffect = 'move'
    setPreview(at)
  }
  function insertion(e, i) {
    const r = e.currentTarget.getBoundingClientRect()
    return i + Number(e.clientX >= r.x + r.width / 2)
  }
  // A file dragged from Files opens where a dropped tab would go, as in GTK.
  async function dropFile({ id, path }, at) {
    try {
      const kind = await window.flowmux.service({ op: 'fileKind', id, path })
      if (kind === 'binary') return ui.toast('The editor cannot open this file.')
      const place = typeof at === 'number' ? { index: at } : at === 'tab' ? {} : { direction: at }
      send({ op: 'surface', kind: 'editor', pane: p.id, value: path, ...place })
    } catch (e) {
      ui.toast(e.message)
    }
  }
  function drop(e, at) {
    e.preventDefault()
    e.stopPropagation()
    setPreview(null)
    const key = e.dataTransfer.getData(agentType)
    if (key)
      return ui.openHosted(
        ui.managed.find((row) => row.key === key),
        p.id,
      )
    const file = e.dataTransfer.getData(fileType)
    if (file) return dropFile(JSON.parse(file), at)
    const id = e.dataTransfer.getData(tabType)
    if (!id) return
    acceptDrop(id)
    if (at === 'vertical' || at === 'horizontal')
      return send({ op: 'splitTab', id, pane: p.id, direction: at })
    const from = p.content.surfaces.findIndex((t) => t.id === id)
    const index = typeof at === 'number' ? at : p.content.surfaces.length
    if (from !== -1 && at === 'tab') return
    move(id, p.id, index - Number(from >= 0 && from < index))
  }
  useLayoutEffect(() => {
    if (preview === null) return
    const reset = () => setPreview(null)
    document.addEventListener('dragend', reset)
    document.addEventListener('drop', reset, true)
    return () => {
      document.removeEventListener('dragend', reset)
      document.removeEventListener('drop', reset, true)
    }
  }, [preview !== null])
  // Native pages and editor frames take drag events before they reach the pane.
  const [dragging, setDragging] = useState(false)
  useEffect(() => {
    const doc = root.current.ownerDocument
    const start = (e) =>
      setDragging([tabType, agentType, fileType].some((type) => e.dataTransfer?.types.includes(type)))
    const end = () => setDragging(false)
    doc.addEventListener('dragstart', start)
    doc.addEventListener('dragend', end)
    doc.addEventListener('drop', end, true)
    return () => {
      doc.removeEventListener('dragstart', start)
      doc.removeEventListener('dragend', end)
      doc.removeEventListener('drop', end, true)
    }
  }, [])
  return (
    <div
      className={'pane' + (selected ? ' focused' : '')}
      ref={root}
      data-pane={p.id}
      data-dragging={dragging || undefined}
      data-drop={typeof preview === 'string' ? preview : undefined}
      onDragOver={(e) => drag(e, zone(e))}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) setPreview(null)
      }}
      onDrop={(e) => drop(e, zone(e))}
      onPointerDown={(e) => {
        if (!selected && !e.target.closest('.tab')) activate(tab.id)
      }}
    >
      <div className="tabbar">
        <div
          role="tablist"
          className="strip"
          aria-label="Pane tabs"
          onWheel={(e) => {
            if (!e.deltaX) e.currentTarget.scrollLeft += e.deltaY
          }}
          onDragOver={(e) => drag(e, p.content.surfaces.length)}
          onDrop={(e) => drop(e, p.content.surfaces.length)}
        >
          {p.content.surfaces.map((t, i) => (
            <div
              key={t.id}
              data-surface={t.id}
              data-marker={
                preview === i
                  ? 'before'
                  : preview === i + 1 && preview === p.content.surfaces.length
                    ? 'after'
                    : undefined
              }
              className={'tab' + (t.id === tab.id ? ' is-active' : '')}
              draggable
              onDragStart={(e) => {
                beginDrag(e, t.id)
                e.dataTransfer.setData(tabType, t.id)
                e.dataTransfer.setDragImage(e.currentTarget, 12, 12)
                e.currentTarget.classList.add('dragging')
                e.dataTransfer.effectAllowed = 'move'
              }}
              onDragEnd={(e) => {
                e.currentTarget.classList.remove('dragging')
                endDrag(e, t.id)
              }}
              onDragOver={(e) => drag(e, insertion(e, i))}
              onDrop={(e) => drop(e, insertion(e, i))}
              onContextMenu={(e) => ui.tabMenu(e, t)}
              onAuxClick={(e) => {
                if (e.button === 1) ui.closeTab(p, t)
              }}
            >
              <button
                role="tab"
                title={ui.tabLabel(t)}
                aria-selected={t.id === tab.id}
                tabIndex={t.id === tab.id ? 0 : -1}
                onKeyDown={(e) => {
                  if (e.altKey || e.ctrlKey || e.metaKey || composing(e)) return
                  const n = p.content.surfaces.length
                  const dest = {
                    ArrowLeft: (i + n - 1) % n,
                    ArrowRight: (i + 1) % n,
                    Home: 0,
                    End: n - 1,
                  }[e.key]
                  if (dest === undefined) return
                  e.preventDefault()
                  if (dest !== i) {
                    focusTab.current = p.content.surfaces[dest].id
                    activate(focusTab.current)
                  }
                }}
                onClick={() => {
                  ui.leaveReview(p)
                  activate(t.id)
                  focusTerminal(t.id)
                }}
                onDoubleClick={() => ui.renameTab(t)}
              >
                <Icon
                  name={{ browser: 'web', editor: 'diff', chat: 'chat' }[t.kind.type] || 'term'}
                />
                <span>{ui.tabLabel(t)}</span>
              </button>
              <Tool label="Close tab" name="x" run={() => ui.closeTab(p, t)} />
            </div>
          ))}
        </div>
        {ui.zoom === p.id && <span className="zoom-badge">Zoomed</span>}
        <div className="controls">
          {tools.map(([label, icon, run]) => (
            <Tool key={label} label={label} name={icon} run={run} />
          ))}
          <Tool label="Pane actions" name="more" run={more} />
        </div>
      </div>
      {typeof preview === 'string' && <div className="drop-zone" aria-hidden="true" />}
      {ui.find === tab.id && !review && <FindBar key={tab.id} id={tab.id} close={ui.closeFind} />}
      {!review && ui.loadErrors[tab.id] && (
        <div className="load-error" role="alert">
          Could not open {ui.loadErrors[tab.id].url} · {ui.loadErrors[tab.id].text}
        </div>
      )}
      {review ? (
        <Review ui={ui} key={tab.id} id={tab.id} pane={p.id} back={() => ui.leaveReview(p)} />
      ) : tab.kind.type === 'browser' ? (
        <Browser key={tab.id} ui={ui} tab={tab} pane={p} covered={ui.covered || dragging || preview !== null} />
      ) : tab.kind.type === 'editor' ? null : tab.kind.type === 'chat' ? (
        <Chat key={tab.id} tab={tab} pane={p} ui={ui} />
      ) : ui.offlineSsh(tab.id) ? (
        <>
          <div className="row">
            <span>SSH disconnected · {ui.offlineSsh(tab.id)}</span>
            <button className="ok" onClick={() => send({ op: 'reconnectSsh', id: tab.id })}>
              Reconnect
            </button>
          </div>
          <Terminal suspended={ui.suspended} id={tab.id} menu={(e) => ui.terminalMenu(e, p)} />
        </>
      ) : (
        <Terminal suspended={ui.suspended} id={tab.id} menu={(e) => ui.terminalMenu(e, p)} />
      )}
      {editors.map(t => <Editor key={t.id} tab={t} ui={ui} hidden={t !== tab} />)}
    </div>
  )
}
