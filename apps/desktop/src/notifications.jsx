// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useRef, useState } from 'react'
import { Tool, Emblem } from './icons'

export function Inbox({ items, update, open, spaces }) {
  const [unread, setUnread] = useState(false)
  const [workspace, setWorkspace] = useState('')
  const [kind, setKind] = useState('')
  const [more, setMore] = useState(false)
  const actions = useRef()
  const filtered = items.filter(
    (x) => (!kind || x.kind === kind) && (!workspace || x.workspace === workspace),
  )
  const visible = filtered.filter((x) => !unread || !x.read)
  const pending = items.filter((x) => !x.read).length
  return (
    <div
      className="inbox"
      onKeyDown={(e) => {
        if (more && e.key === 'Escape') {
          e.preventDefault()
          e.stopPropagation()
          setMore(false)
          actions.current.querySelector('button').focus()
        }
      }}
    >
      <div className="row">
        <strong className="grow">Notifications · {pending} unread</strong>
        <button
          disabled={!pending}
          onClick={() => update((old) => old.map((x) => ({ ...x, read: true })))}
        >
          Mark all read
        </button>
        <div
          className="notice-actions"
          ref={actions}
          onBlur={(e) => {
            if (!e.currentTarget.contains(e.relatedTarget)) setMore(false)
          }}
        >
          <Tool name="more" label="Notification actions" run={() => setMore(!more)} />
          {more && (
            <div className="notice-more">
              <button
                onClick={() => {
                  update((old) => old.filter((x) => !x.read))
                  setMore(false)
                }}
              >
                Delete read notifications
              </button>
              <button
                onClick={() => {
                  update([])
                  setMore(false)
                }}
              >
                Delete all notifications
              </button>
            </div>
          )}
        </div>
      </div>
      <div className="filters">
        <button aria-pressed={!unread} onClick={() => setUnread(false)}>
          All {filtered.length}
        </button>
        <button aria-pressed={unread} onClick={() => setUnread(true)}>
          Unread {filtered.filter((x) => !x.read).length}
        </button>
      </div>
      <div className="row">
        <select
          aria-label="Filter by notification type"
          value={kind}
          onChange={(e) => setKind(e.target.value)}
        >
          <option value="">All types</option>
          <option>Information</option>
          <option value="Input request">Input requests</option>
          <option value="Error">Errors</option>
          <option>Completed</option>
        </select>
        <select
          aria-label="Filter by workspace"
          value={workspace}
          onChange={(e) => setWorkspace(e.target.value)}
        >
          <option value="">All workspaces</option>
          {spaces.map((w) => (
            <option key={w.id} value={w.id}>
              {w.name}
            </option>
          ))}
        </select>
      </div>
      <div className="notice-list">
        {visible.map((x) => (
          <div key={x.uid} className="row">
            <button className="notice-open grow" onClick={() => open(x)}>
              <span className="notice-icon" role="img" aria-label={x.agent || 'Terminal'} title={x.agent || 'Terminal'}>
                <Emblem name={x.agent} />
              </span>
              <div className="grow">
                <div className="row">
                  <b>{x.kind}</b>
                  {!x.read && <i aria-label="Unread">●</i>}
                  <time>{new Date(x.time).toLocaleTimeString()}</time>
                </div>
                <strong title={x.title}>{x.title}</strong>
                {x.source !== x.body && <small title={x.source}>{x.source}</small>}
                {x.body && <span className="notice-body" title={x.body}>{x.body}</span>}
              </div>
            </button>
            <Tool name="x" label={'Delete notification · ' + x.title}
              run={() => update(old => old.filter(item => item.uid !== x.uid))} />
          </div>
        ))}
        {!visible.length && (
          <p>{items.length ? 'No notifications match these filters.' : 'No notifications yet.'}</p>
        )}
      </div>
    </div>
  )
}
