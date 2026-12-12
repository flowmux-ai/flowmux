// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState, useEffect, useLayoutEffect, useRef } from 'react'
import { Icon, Tool } from './icons'
import { mount, focusTerminal } from './terminal'
const { send } = window.flowmux
export const leaves = (n) => (n.kind === 'leaf' ? [n] : [...leaves(n.first), ...leaves(n.second)])
export const activeTab = (p) => p.content.surfaces.find((t) => t.id === p.content.active)
export const activate = (id) => send({ op: 'activate', id })
export const move = (id, pane, index) => send({ op: 'move', id, pane, index })
function Terminal({ id }) {
  const ref = useRef(null),
    map = useRef(null)
  useLayoutEffect(() => mount(id, ref.current, map.current), [id])
  return (
    <div className="screen" ref={ref}>
      <canvas width="40" ref={map} className="minimap" aria-hidden="true" />
    </div>
  )
}
function Review({ id, back }) {
  const [file, setFile] = useState(0),
    [query, setQuery] = useState(''),
    [revision, bump] = useState(0)
  const [result, setResult] = useState(null)
  useEffect(() => {
    let live = true
    window.flowmux
      .review(id)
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
  }, [id, revision])
  return (
    <div className="review">
      <div className="row review-head">
        <Tool label="Back to previous tab" name="back" run={back} />
        <strong>Code Review</strong>
        <span className="grow" />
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
function Pane({ pane: p, ui }) {
  const root = useRef(null)
  const tab = activeTab(p)
  const selected = ui.w.focus === p.id
  const tools = ui.tools(p)
  const review = ui.review === tab.id
  function more(e) {
    const compact = root.current.clientWidth <= 245
    ui.menu(e, [
      ...(compact ? tools.map(([name, icon, run]) => [name, run]) : []),
      ['Code Review', () => ui.toggleReview(p)],
      ['Close Pane', () => ui.closePane(p)],
    ])
  }
  useLayoutEffect(() => {
    root.current
      .querySelector('.tab.is-active')
      ?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
    if (selected && !review && !ui.popup) focusTerminal(tab.id)
  }, [selected, tab.id, review, ui.popup])
  function drop(e, index) {
    e.preventDefault()
    e.stopPropagation()
    const id = e.dataTransfer.getData('application/x-flowmux-tab')
    if (id) move(id, p.id, index)
  }
  return (
    <div
      className={'pane' + (selected ? ' focused' : '')}
      ref={root}
      data-pane={p.id}
      onPointerDown={(e) => {
        if (!selected && !e.target.closest('.tab')) activate(tab.id)
      }}
    >
      <div className="tabbar">
        <div
          role="tablist"
          className="strip"
          onDragOver={(e) => e.preventDefault()}
          onDrop={(e) => drop(e, p.content.surfaces.length)}
        >
          {p.content.surfaces.map((t, i) => (
            <div
              key={t.id}
              className={'tab' + (t.id === tab.id ? ' is-active' : '')}
              draggable
              onDragStart={(e) => {
                e.dataTransfer.setData('application/x-flowmux-tab', t.id)
                e.dataTransfer.effectAllowed = 'move'
              }}
              onDrop={(e) => drop(e, i)}
              onContextMenu={(e) => ui.tabMenu(e, t)}
              onAuxClick={(e) => {
                if (e.button === 1) ui.closeTab(p, t)
              }}
            >
              <button
                role="tab"
                title={t.title}
                aria-selected={t.id === tab.id}
                onClick={() => {
                  ui.leaveReview()
                  activate(t.id)
                  focusTerminal(t.id)
                }}
                onDoubleClick={() => ui.renameTab(t)}
              >
                <Icon name="term" />
                <span>{t.title}</span>
              </button>
              <Tool label="Close tab" name="x" run={() => ui.closeTab(p, t)} />
            </div>
          ))}
        </div>
        <div className="controls">
          {tools.map(([label, icon, run]) => (
            <Tool key={label} label={label} name={icon} run={run} />
          ))}
          <Tool label="Pane actions" name="more" run={more} />
        </div>
      </div>
      {review ? (
        <Review key={tab.id} id={tab.id} back={ui.leaveReview} />
      ) : (
        <Terminal id={tab.id} />
      )}
    </div>
  )
}
