// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useState } from 'react'
import { Tool, Icon } from './icons'
import { AgentLabel, statusText } from './agents'
import { thread } from './surfaces'
const { service, send, copy } = window.flowmux
function Directory({ path, ui, request, depth = 0 }) {
  const [files, set] = useState([]),
    [opened, toggle] = useState(new Set()),
    [error, fail] = useState('')
  useEffect(() => {
    let alive = true
    request('files', { path })
      .then((rows) => {
        if (alive) set(rows)
      })
      .catch((e) => {
        if (alive) fail(e.message)
      })
    return () => {
      alive = false
    }
  }, [path, ui.revision])
  return (
    <>
      {error && <p className="warning">{error}</p>}
      {files.map((file) => (
        <React.Fragment key={file.path}>
          <button
            className="file-row"
            title={file.path}
            style={{ paddingLeft: 8 + depth * 15 }}
            onContextMenu={(e) =>
              ui.menu(e, [
                ...(file.folder
                  ? [
                      [
                        'New file',
                        () =>
                          ui.ask('New file', '', (name) =>
                            ui.change('create', { name, path: file.path }),
                          ),
                      ],
                      [
                        'New folder',
                        () =>
                          ui.ask('New folder', '', (name) =>
                            ui.change('create', { name, path: file.path, folder: true }),
                          ),
                      ],
                    ]
                  : []),
                ['Copy path', () => copy(file.path)],
                [
                  'Show in folder',
                  () => request('reveal', { path: file.path }).catch((e) => fail(e.message)),
                ],
                [
                  'Rename',
                  () =>
                    ui.ask('Rename', file.name, (name) =>
                      ui.change('rename', { path: file.path, name }),
                    ),
                ],
                [
                  'Move to Trash',
                  () =>
                    ui.confirm('Move to Trash?', file.path, () =>
                      ui.change('trash', { path: file.path }),
                    ),
                ],
              ])
            }
            onClick={() => {
              if (!file.folder)
                return send({ op: 'surface', kind: 'editor', pane: ui.p.id, value: file.path })
              const next = new Set(opened)
              if (!next.delete(file.path)) next.add(file.path)
              toggle(next)
            }}
          >
            <Icon name={file.folder ? 'folder' : 'diff'} />
            {file.name}
          </button>
          {opened.has(file.path) && (
            <Directory path={file.path} ui={ui} request={request} depth={depth + 1} />
          )}
        </React.Fragment>
      ))}
    </>
  )
}
function AccountUsage() {
  const [rows, setRows] = useState([])
  useEffect(() => {
    let live = true
    const refresh = () =>
      service({ op: 'accountUsage' })
        .then((data) => {
          if (live) setRows(data)
        })
        .catch(() => {})
    refresh()
    const timer = setInterval(refresh, 5000)
    return () => {
      live = false
      clearInterval(timer)
    }
  }, [])
  return (
    rows.length > 0 && (
      <div className="account-usage">
        <strong>Desktop chat usage by account</strong>
        {rows.map((row) => (
          <div key={row.provider + row.account}>
            {row.provider} · {row.account} · {(row.input + row.output).toLocaleString()} tokens
            <small>
              {row.input.toLocaleString()} in · {row.output.toLocaleString()} out ·{' '}
              {row.missing && !row.cost
                ? 'Cost unavailable'
                : '$' + row.cost.toFixed(4) + (row.missing ? ' (partial)' : '')}
            </small>
          </div>
        ))}
      </div>
    )
  )
}
export function People({ ui, usage = false, accounts = false }) {
  return (
    <div className="people">
      {accounts && <AccountUsage />}
      {ui.agents
        .filter((x) => !usage || thread(x.t.id)?.tokens)
        .map(({ agent, w, t }) => (
          <button key={t.id} onClick={() => ui.focusAgent(t.id)} title={t.title}>
            <AgentLabel agent={agent} />
            <small>
              {w.name} ·{' '}
              {usage
                ? (thread(t.id)?.tokens || 0).toLocaleString() + ' tokens'
                : statusText[agent.status]}
            </small>
          </button>
        ))}
      {!ui.agents.some((x) => !usage || thread(x.t.id)?.tokens) && (
        <p>{usage ? 'No usage data' : 'No active sessions'}</p>
      )}
    </div>
  )
}
export function Panel({ name, ui, tab }) {
  const [revision, bump] = useState(0),
    [trees, setTrees] = useState([]),
    [status, setStatus] = useState(''),
    [error, fail] = useState('')
  const request = (op, args) => service({ op, id: tab.id, ...args })
  const reload = () => bump((x) => x + 1)
  const change = async (op, args) => {
    try {
      await request(op, args)
      reload()
    } catch (e) {
      fail(e.message)
    }
  }
  useEffect(() => {
    let live = true
    fail('')
    if (name === 'Worktrees')
      Promise.all([request('status'), request('worktrees')])
        .then(([s, t]) => {
          if (live) {
            setStatus(s)
            setTrees(t)
          }
        })
        .catch((e) => {
          if (live) fail(e.message)
        })
    return () => {
      live = false
    }
  }, [revision, tab.id, tab.kind.cwd])
  const [sessions, setSessions] = useState([])
  useEffect(() => {
    if (name !== 'Agent sessions') return
    let live = true
    request('sessions')
      .then((rows) => {
        if (live) setSessions(rows)
      })
      .catch((e) => {
        if (live) fail(e.message)
      })
    return () => {
      live = false
    }
  }, [name, tab.id, tab.kind.cwd, ui.agents.length, revision])
  const files = name === 'File browser'
  return (
    <section className="project-panel">
      <div className="row">
        <strong className="grow">{name}</strong>
        {files && (
          <>
            <Tool
              name="plus"
              label="New file"
              run={() => ui.ask('New file', '', (name) => change('create', { name }))}
            />
            <Tool
              name="folder"
              label="New folder"
              run={() =>
                ui.ask('New folder', '', (name) => change('create', { name, folder: true }))
              }
            />
          </>
        )}
        {name === 'Worktrees' && (
          <Tool
            name="plus"
            label="New worktree"
            run={() => ui.ask('New branch', '', (branch) => change('addTree', { branch }))}
          />
        )}
        {name !== 'Agent sessions' && <Tool name="reset" label="Refresh" run={reload} />}
        <Tool name="x" label={'Close ' + name} run={() => ui.toggle(name)} />
      </div>
      {error && <p className="warning">{error}</p>}
      <div className="panel-scroll">
        {files ? (
          <>
            <small>{tab.kind.cwd}</small>
            <Directory
              key={tab.kind.cwd}
              path={tab.kind.cwd}
              ui={{ ...ui, change, revision }}
              request={request}
            />
          </>
        ) : name === 'Agent sessions' ? (
          <>
            <People ui={ui} />
            {sessions.map((s) => (
              <button
                key={s.sessionId}
                title={s.sessionId}
                className="tree-path"
                onClick={() => ui.resume(s)}
              >
                <strong>{s.provider}</strong>
                <small>
                  {new Date(s.updated).toLocaleString()} · {s.sessionId.slice(0, 8)}
                </small>
              </button>
            ))}
          </>
        ) : (
          <>
            <pre>{status}</pre>
            {trees.map((t) => (
              <div className="row" key={t.path}>
                <button className="grow tree-path" onClick={() => ui.launch({ cwd: t.path })}>
                  <strong>{t.branch}</strong>
                  <small>{t.path}</small>
                </button>
                {!t.locked && (
                  <Tool
                    label="Remove worktree"
                    name="x"
                    run={() =>
                      ui.confirm('Remove worktree?', t.path, () =>
                        change('removeTree', { path: t.path }),
                      )
                    }
                  />
                )}
              </div>
            ))}
          </>
        )}
      </div>
    </section>
  )
}
export function AgentPicker({ mode, open, close }) {
  const [name, setName] = useState('codex')
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault()
        close()
        open(name)
      }}
    >
      <div className="row picker">
        <label htmlFor="provider">Agent</label>
        <select id="provider" value={name} onChange={(e) => setName(e.target.value)}>
          {(mode === 'chat' ? ['codex', 'claude'] : ['codex', 'claude', 'gemini', 'opencode']).map(
            (provider) => (
              <option key={provider} value={provider}>
                {provider}
              </option>
            ),
          )}
        </select>
      </div>
      <div className="actions">
        <button type="button" onClick={close}>
          Cancel
        </button>
        <button className="ok" type="submit">
          Open
        </button>
      </div>
    </form>
  )
}
