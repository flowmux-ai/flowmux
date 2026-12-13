// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState, useEffect, useLayoutEffect, useRef } from 'react'
import { beginDrag, endDrag, acceptDrop } from './windows'
import { Browser, Editor, Chat, reviewNotes, prepareReview } from './surfaces'
import { FindBar } from './search'
import { Icon, Tool } from './icons'
import { mount, focusTerminal } from './terminal'
const { send } = window.flowmux
export const leaves = (n) => (n.kind === 'leaf' ? [n] : [...leaves(n.first), ...leaves(n.second)])
export const activeTab = (p) => p.content.surfaces.find((t) => t.id === p.content.active)
export const activate = (id) => send({ op: 'activate', id })
export const move = (id, pane, index) => send({ op: 'move', id, pane, index })
function Terminal({ id, menu, suspended }) {
  const ref = useRef(null),
    map = useRef(null)
  useLayoutEffect(
    () => (suspended ? undefined : mount(id, ref.current, map.current)),
    [id, suspended],
  )
  return (
    <div className="screen" onContextMenu={menu} ref={ref}>
      <canvas width="40" ref={map} className="minimap" aria-hidden="true" />
    </div>
  )
}
function Review({ id, back, ui }) {
  const [history, setHistory] = useState([]),
    [commit, setCommit] = useState('')
  const [target, setTarget] = useState(''),
    [, redraw] = useState(0)
  useEffect(() => {
    window.flowmux
      .service({ op: 'history', id })
      .then(setHistory)
      .catch(() => setHistory([]))
  }, [id])
  const notes = reviewNotes(id)
  const [file, setFile] = useState(0),
    [query, setQuery] = useState(''),
    [revision, bump] = useState(0)
  const [result, setResult] = useState(null)
  useEffect(() => {
    let live = true
    window.flowmux
      .review(id, commit)
      .then((r) => {
        if (live)
          setResult(
            r.error
              ? { error: r.error }
              : {
                  files: r.diff
                    .split(/^diff --git /m)
                    .filter(Boolean)
                    .map((text) => ({
                      name: text.split('\n', 1)[0].split(' b/').pop(),
                      text: text.slice(text.indexOf('\n') + 1),
                    })),
                },
          )
      })
      .catch((err) => {
        if (live) setResult({ error: err.message })
      })
    return () => {
      live = false
    }
  }, [id, revision, commit])
  const filename = result?.files?.[file]?.name
  const noteKey = (commit || 'HEAD') + ' · ' + filename
  return (
    <div className="review">
      <div className="row review-head">
        <Tool label="Back to previous tab" name="back" run={back} />
        <strong>Code Review</strong>
        <select
          className="grow"
          aria-label="History"
          value={commit}
          onChange={(e) => {
            setFile(0)
            setCommit(e.target.value)
          }}
        >
          <option value="">Working tree</option>
          {history.map((line) => (
            <option key={line} value={line.slice(0, line.indexOf('\t'))}>
              {line.slice(0, 7) + ' ' + line.slice(line.indexOf('\t') + 1)}
            </option>
          ))}
        </select>
        <Tool
          label="Refresh changes"
          name="reset"
          run={() => {
            setFile(0)
            bump((x) => x + 1)
          }}
        />
      </div>
      {result?.files?.length ? (
        <div className="review-body">
          <div className="file-list">
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search files"
            />
            {result.files.map(
              (x, i) =>
                x.name.toLowerCase().includes(query.toLowerCase()) && (
                  <button
                    key={i}
                    className={i === file ? 'highlight' : ''}
                    onClick={() => setFile(i)}
                  >
                    {x.name}
                  </button>
                ),
            )}
          </div>
          <pre>
            {result.files[file]?.text.split('\n').map((line, i) => (
              <div key={i} className={line[0] === '+' ? 'add' : line[0] === '-' ? 'del' : ''}>
                {line || ' '}
              </div>
            ))}
          </pre>
        </div>
      ) : (
        <p>{result?.error || (!result ? 'Loading…' : 'No changes')}</p>
      )}
      {filename && (
        <div className="row review-notes">
          <textarea
            className="comment grow"
            placeholder="Add comment"
            aria-label="Review comment"
            value={notes[noteKey] || ''}
            onChange={(e) => {
              notes[noteKey] = e.target.value
              redraw((n) => n + 1)
            }}
          />
          <select aria-label="Send to" value={target} onChange={(e) => setTarget(e.target.value)}>
            <option value="">Copy</option>
            {ui.chats.map(({ w, t }) => (
              <option key={t.id} value={t.id}>
                {w.name} · {t.title}
              </option>
            ))}
          </select>
          <button
            disabled={!notes[noteKey]?.trim()}
            onClick={() => {
              const body = noteKey + '\n' + notes[noteKey]
              if (!target) return window.flowmux.copy(body)
              prepareReview(target, body)
              ui.jump(target)
            }}
          >
            {target ? 'Open in chat' : 'Copy'}
          </button>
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
  function start(e) {
    const handle = e.currentTarget
    handle.setPointerCapture(e.pointerId)
    const box = ref.current.getBoundingClientRect()
    let ratio = node.ratio
    handle.onpointermove = (event) => {
      const offset = horizontal ? event.clientX - box.x : event.clientY - box.y
      const min = Math.min(0.45, (horizontal ? 130 : 85) / box[prop])
      ratio = Math.max(min, Math.min(1 - min, offset / box[prop]))
      setDrag(ratio)
    }
    handle.onlostpointercapture = () => {
      handle.onpointermove = null
      send({ op: 'ratio', pane: node.id, ratio })
      setDrag(null)
    }
  }
  return (
    <div ref={ref} className={'split ' + node.direction}>
      <div className="split-first" style={{ flexBasis: (drag ?? node.ratio) * 100 + '%' }}>
        <Tree node={node.first} ui={ui} />
      </div>
      <div role="separator" className="divider" onPointerDown={start} />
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
  const review = ui.review === tab.id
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
    else if (!e.dataTransfer.types.includes(tabType)) return
    e.preventDefault()
    e.stopPropagation()
    e.dataTransfer.dropEffect = 'move'
    setPreview(at)
  }
  function insertion(e, i) {
    const r = e.currentTarget.getBoundingClientRect()
    return i + Number(e.clientX >= r.x + r.width / 2)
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
  return (
    <div
      className={'pane' + (selected ? ' focused' : '')}
      ref={root}
      data-pane={p.id}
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
                title={t.title}
                aria-selected={t.id === tab.id}
                tabIndex={t.id === tab.id ? 0 : -1}
                onKeyDown={(e) => {
                  if (e.altKey || e.ctrlKey || e.metaKey || e.isComposing) return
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
                  ui.leaveReview()
                  activate(t.id)
                  focusTerminal(t.id)
                }}
                onDoubleClick={() => ui.renameTab(t)}
              >
                <Icon
                  name={{ browser: 'web', editor: 'diff', chat: 'chat' }[t.kind.type] || 'term'}
                />
                <span>{t.title}</span>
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
      {review ? (
        <Review ui={ui} key={tab.id} id={tab.id} back={ui.leaveReview} />
      ) : tab.kind.type === 'browser' ? (
        <Browser key={tab.id} ui={ui} tab={tab} covered={ui.covered || !!preview} />
      ) : tab.kind.type === 'editor' ? (
        <Editor key={tab.id} tab={tab} ui={ui} />
      ) : tab.kind.type === 'chat' ? (
        <Chat key={tab.id} tab={tab} pane={p} ui={ui} />
      ) : ui.offlineSsh(tab.id) ? (
        <div className="row">
          <span>SSH disconnected · {ui.offlineSsh(tab.id)}</span>
          <button className="ok" onClick={() => send({ op: 'reconnectSsh', id: tab.id })}>
            Reconnect
          </button>
        </div>
      ) : (
        <Terminal suspended={ui.suspended} id={tab.id} menu={(e) => ui.terminalMenu(e, p)} />
      )}
    </div>
  )
}
