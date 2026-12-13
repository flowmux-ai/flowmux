// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState } from 'react'
import { leaves } from './panes'

export function destinations(views, ssh) {
  return views.flatMap((view) =>
    view.spaces
      .filter((w) => !w.ssh && !w.background)
      .flatMap((w) =>
        leaves(w.root).flatMap((p, i) => {
          const t = p.content.surfaces.find((t) => t.kind.type === 'terminal' && !ssh?.[t.id])
          return t
            ? [
                {
                  workspace: w.id,
                  pane: p.id,
                  label: w.name + ' / Pane ' + (i + 1) + ' / ' + t.title,
                },
              ]
            : []
        }),
      ),
  )
}

export function Destination({ ui, model, close }) {
  const { row, choices } = model
  const local = choices.filter((d) => d.workspace === ui.w?.id)
  const [pane, select] = useState(() => {
    for (const id of [ui.w?.focus, ...ui.recentPanes])
      if (local.some((d) => d.pane === id)) return id
    return local[0]?.pane || ''
  })
  const [error, fail] = useState('')
  const [busy, setBusy] = useState(false)
  const stale = !busy && !ui.hosted.some((a) => a.key === row.key && a.ready)
  const submit = async (e) => {
    e.preventDefault()
    if (busy || stale) return
    const dest = choices.find((d) => d.pane === pane)
    if (pane && !dest) return fail('Choose a local terminal pane again.')
    setBusy(true)
    try {
      await ui.attach(row.key, dest)
      close()
    } catch (e) {
      fail(e.message)
      setBusy(false)
    }
  }
  return (
    <form onSubmit={submit}>
      <p>
        {row.provider} · {row.label}
        <br />
        Choose a local terminal pane. The same agent keeps running; existing tabs are preserved.
      </p>
      <label>
        Agent destination
        <select
          aria-label="Agent destination"
          disabled={busy}
          value={pane}
          onChange={(e) => select(e.target.value)}
        >
          {choices.map((d) => (
            <option value={d.pane} key={d.pane}>
              {d.label}
            </option>
          ))}
          <option value="">New workspace</option>
        </select>
        <small>New workspaces use the agent's project: {row.cwd}</small>
      </label>
      {(error || stale) && (
        <p role="alert">{error || "The agent's view changed. Choose its destination again."}</p>
      )}
      <div className="actions">
        <button type="button" disabled={busy} onClick={close}>
          Cancel
        </button>
        <button type="submit" className="ok" disabled={busy || stale}>
          {busy ? 'Connecting…' : row.moving ? 'Move agent' : 'Open agent'}
        </button>
      </div>
    </form>
  )
}
