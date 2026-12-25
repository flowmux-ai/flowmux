// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useLayoutEffect, useRef } from 'react'
import { summary, matchesWork } from '../transcript-work.cjs'

// The transcript outlives its tab view and owns the changes for this turn.
const undone = new WeakSet()

export function ChangedFiles({ latest, rows, tab, toast, open, insert, review }) {
  const files = new Map()
  const [, refresh] = React.useReducer(n => n + 1, 0)
  for (const row of rows) {
    if (row.failed || row.running || row.interrupted) continue
    for (const change of row.changes || []) {
      if (!files.has(change.path)) files.set(change.path, { key: row.editKey, change, diffs: [] })
      files.get(change.path).diffs.push(change.diff)
    }
  }
  if (!files.size) return null
  return <details className="chat-work chat-changes" open>
    <summary>Changed files · {files.size}</summary>
    <button onClick={review}>Review changes</button>
    {[...files].map(([path, { key, change, diffs }]) => (
      <div key={path} className="row" style={{ flexWrap: 'wrap' }}>
        <button className="grow" style={{ overflowWrap: 'anywhere' }} onClick={() => open(path)}>{path}</button>
        <button title="Mention file" onClick={() => insert('@' + path + ' ')}>@</button>
        {diffs.every(Boolean) && <button onClick={() => insert('In ' + path + ':\n```diff\n' + diffs.join('\n') + '\n```\n')}>Quote diff</button>}
        {key && <button className="undo-edit" title={latest ? '' : 'Only the latest completed turn can be undone'}
          disabled={!latest || undone.has(change)} onClick={async () => {
          try {
            if (await window.flowmux.service({ op: 'undoChatFile', id: tab, key, path })) {
              undone.add(change)
              refresh()
            }
          } catch (error) { toast(error.message) }
        }}>{undone.has(change) ? 'Undone' : 'Undo changes'}</button>}
      </div>
    ))}
  </details>
}

export function diffClass(line) {
  if (/^(?:diff --git|---|\+\+\+)[ \t]/.test(line)) return 'diff-header'
  if (line.startsWith('@@')) return 'diff-hunk'
  if (line.startsWith('+')) return 'add'
  if (line.startsWith('-')) return 'del'
}

export const WorkDetail = React.memo(function WorkDetail({ text, diff, ...props }) {
  if (!diff) return <pre {...props}>{text}</pre>
  return (
    <pre className="chat-diff" {...props}>
      {text.split(/(?<=\n)/).map((line, i) => (
        <span key={i} className={diffClass(line)}>
          {line}
        </span>
      ))}
    </pre>
  )
})

function Fold({ title, failed, match, live, children }) {
  const ref = useRef()
  const [expanded, setExpanded] = React.useState(Boolean(failed || match || live))
  useLayoutEffect(() => {
    ref.current.open = Boolean(failed || match || live)
    setExpanded(ref.current.open)
  }, [failed, match, live])
  return (
    <details
      className={'chat-work' + (failed ? ' failed' : '')}
      ref={ref}
      onToggle={(event) => setExpanded(event.currentTarget.open)}
    >
      <summary title={title}>{title}</summary>
      {expanded && children()}
    </details>
  )
}
const stop = (row, tab, toast) =>
  window.flowmux.service({ op: 'stopChatTask', id: tab, task: row.task }).catch((e) => toast(e.message))
function AgentDetail({ row, tab, toast }) {
  const dialog = useRef()
  return <div className="row">
    <button onClick={() => dialog.current.showModal()}>Open agent</button>
    {row.running && row.task && <button onClick={() => stop(row, tab, toast)}>Stop agent</button>}
    <dialog ref={dialog} className="agent-detail">
      <strong>{row.title}</strong>
      <p>{[row.activity, row.background && 'Background', row.tokens && row.tokens + ' tokens',
        row.duration != null && Math.round(row.duration / 1000) + 's'].filter(Boolean).join(' · ')}</p>
      <pre>{row.detail}</pre>
      <button onClick={() => dialog.current.close()}>Close</button>
    </dialog>
  </div>
}
export const ChatWork = React.memo(function ChatWork({ rows, query, live, tab, toast }) {
  const children = new Map(),
    failed = new Set(),
    matched = new Set(),
    roots = []
  for (const row of rows) {
    const parent = children.get(row.parent)
    if (parent) parent.push(row)
    else roots.push(row)
    children.set(row.id, [])
  }
  // Open the entire path to a failing or matching nested tool.
  for (let i = rows.length - 1; i >= 0; i--) {
    const row = rows[i]
    const nested = children.get(row.id)
    if (row.failed || nested.some((r) => failed.has(r.id))) failed.add(row.id)
    if (matchesWork(row, query) || nested.some((r) => matched.has(r.id))) matched.add(row.id)
  }
  function entry(row) {
    const nested = children.get(row.id)
    const prefix = row.failed ? 'Failed' : row.running ? 'Running' : row.interrupted
    const title = [prefix, row.title, nested.length ? summary(nested) : null]
      .filter(Boolean)
      .join(' · ')
    return (
      <Fold
        key={row.id}
        title={title}
        failed={failed.has(row.id)}
        match={matched.has(row.id)}
        live={live && (row.running || row === rows.at(-1) || row.kind === 'plan')}
      >
        {() => (
          <>
            {row.kind === 'agent' ? <AgentDetail row={row} tab={tab} toast={toast} />
              : row.running && row.task && <button onClick={() => stop(row, tab, toast)}>Stop command</button>}
            {(row.detail || row.omitted) && (
              <WorkDetail text={row.omitted ? '…\n' : row.detail} diff={row.kind === 'file change'} />
            )}
            {nested.map(entry)}
          </>
        )}
      </Fold>
    )
  }
  if (roots.length === 1) return entry(roots[0])
  return (
    <Fold
      live={live || roots.some((row) => row.interrupted)}
      title={summary(roots)}
      failed={failed.size > 0}
      match={matched.size > 0}
    >
      {() => roots.map(entry)}
    </Fold>
  )
})
