// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useState } from 'react'
const { send, service } = window.flowmux

export function SshBar({ w, panes, layout, jump, open }) {
  const ids = panes.flatMap((p) =>
    p.content.surfaces.filter((t) => layout.ssh?.[t.id]).map((t) => t.id),
  )
  const live = ids.filter((id) => layout.pids[id])
  const legacy = typeof w.ssh === 'string'
  const ready = live.some((id) => layout.ssh_ready?.includes(id))
  const prompt = live.find((id) => !layout.ssh_ready?.includes(id))
  const state = ready
    ? 'connected'
    : live.length
      ? legacy
        ? 'OpenSSH'
        : 'connecting'
      : 'disconnected'
  const host = (w.ssh.host ?? w.ssh) + ':' + (w.ssh.cwd ?? '~')
  function connect() {
    if (!ids.length) send({ op: 'new', pane: w.focus })
    else for (const id of ids) if (!layout.pids[id]) send({ op: 'reconnectSsh', id })
  }
  return (
    <div className="ssh-bar row" data-state={state}>
      <span title={host}>
        SSH {host} · {state}
      </span>
      {prompt && !legacy && <small>If SSH needs input, open Authentication</small>}
      <button disabled={!!live.length} onClick={connect}>
        Connect
      </button>
      <button
        disabled={!live.length}
        onClick={() => send({ op: 'disconnectSsh', workspace: w.id })}
      >
        Disconnect
      </button>
      <button
        disabled={!live.length}
        title="Open SSH password, key passphrase, host confirmation, or connection output"
        onClick={() => jump(prompt || live[0])}
      >
        Authentication
      </button>
      <button disabled={legacy} onClick={open}>
        Ports
      </button>
    </div>
  )
}

export function SshPorts({ workspace, close }) {
  const [rows, setRows] = useState([]),
    [pending, setPending] = useState(false),
    [error, fail] = useState('')
  const call = (q) => service({ op: 'sshPorts', workspace, ...q })
  useEffect(() => {
    let active = true
    const refresh = (e) => {
      if (e && e.detail !== workspace) return
      call({ action: 'list' })
        .then((data) => {
          if (active) setRows(data)
        })
        .catch((e) => {
          if (active) fail(e.message)
        })
    }
    refresh()
    window.addEventListener('ssh-ports-changed', refresh)
    return () => {
      active = false
      window.removeEventListener('ssh-ports-changed', refresh)
    }
  }, [workspace])
  async function run(q, form) {
    if (pending) return
    setPending(true)
    fail('')
    try {
      const next = await call(q)
      if (q.action !== 'add') return close()
      setRows(next)
      form.reset()
      form.elements.namedItem('remote').focus()
    } catch (e) {
      fail(e.message.replace(/^Error invoking remote method 'desktop:service': Error: /, ''))
    } finally {
      setPending(false)
    }
  }
  function add(e) {
    e.preventDefault()
    const form = e.currentTarget
    const values = new FormData(form)
    for (const field of ['remote', 'local']) {
      const n = values.get(field)
      if (field === 'local' && !n) continue
      if (!/^\d+$/.test(n) || +n < 1 || +n > 65535) {
        form.elements.namedItem(field).focus()
        return fail('Enter a valid ' + field + ' port')
      }
    }
    run(
      {
        action: 'add',
        remote_port: +values.get('remote'),
        local_port: +values.get('local') || null,
        https: values.has('https'),
      },
      form,
    )
  }
  return (
    <form className="ssh-fields" onSubmit={add}>
      {rows.map((row) => (
        <div className="row ssh-port" key={row.id}>
          <span>
            Remote {row.remote_port} → local {row.local_port ?? 'inactive'}
          </span>
          <button
            type="button"
            disabled={pending || !row.local_port}
            onClick={() => run({ action: 'preview', id: row.id })}
          >
            Open preview
          </button>
          <button
            type="button"
            disabled={pending}
            onClick={() => run({ action: 'remove', id: row.id })}
          >
            Remove
          </button>
        </div>
      ))}
      <input
        type="text"
        name="remote"
        inputMode="numeric"
        aria-label="Remote TCP port"
        placeholder="Remote TCP port, e.g. 3000"
        autoComplete="off"
      />
      <input
        type="text"
        name="local"
        inputMode="numeric"
        aria-label="Local port"
        placeholder="Local port (empty = automatic)"
        autoComplete="off"
      />
      <label className="row">
        <input name="https" type="checkbox" />
        HTTPS preview
      </label>
      {error && <div role="alert">{error}</div>}
      <div className="actions">
        <button type="submit" disabled={pending} className="ok">
          Add forwarding
        </button>
      </div>
    </form>
  )
}
