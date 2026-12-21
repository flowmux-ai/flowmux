// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useLayoutEffect, useRef } from 'react'
import { summary, matchesWork } from '../transcript-work.cjs'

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
export const ChatWork = React.memo(function ChatWork({ rows, query, live }) {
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
            {(row.detail || row.omitted) && (
              <pre>
                {row.omitted ? '…\n' : ''}
                {row.detail}
              </pre>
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
