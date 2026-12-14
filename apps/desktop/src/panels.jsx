// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useState } from 'react'
import { Tool } from './icons'
import { AgentLabel, statusText } from './agents'
import { thread } from './surfaces'
import { Files } from './files'
import { SessionPanel } from './session-panel'
const { service } = window.flowmux
function resets(at) {
  const s = Math.floor((at - Date.now()) / 1000)
  if (s <= 0) return 'Reset due'
  if (s < 60) return '<1m'
  if (s < 3600) return Math.floor(s / 60) + 'm'
  if (s < 86400)
    return Math.floor(s / 3600) + 'h ' + String(Math.floor((s % 3600) / 60)).padStart(2, '0') + 'm'
  return Math.floor(s / 86400) + 'd ' + Math.floor((s % 86400) / 3600) + 'h'
}
// GTK's compact token counts.
const compact = (n) =>
  n >= 1e6 ? (n / 1e6).toFixed(1) + 'M' : n >= 1e3 ? (n / 1e3).toFixed(1) + 'K' : String(n)
function PlanLimits() {
  const [plans, setPlans] = useState(null)
  useEffect(() => {
    let live = true
    service({ op: 'planLimits' })
      .then((data) => live && setPlans(data))
      .catch(() => {})
    return () => {
      live = false
    }
  }, [])
  return (
    plans && (
      <div className="account-usage plan-limits">
        <strong>Provider usage</strong>
        {Object.entries(plans)
          .filter(([, p]) => p && typeof p === 'object')
          .map(([name, p]) => (
            <div key={name} data-provider={name}>
              {name}
              {(p.today !== undefined || p.lifetime !== undefined) && (
                <small>
                  {[
                    p.today !== undefined && 'Today ' + compact(p.today) + ' tokens',
                    p.lifetime !== undefined && 'Lifetime ' + compact(p.lifetime),
                  ]
                    .filter(Boolean)
                    .join(' · ')}
                </small>
              )}
              {Object.entries(p.byModel || {}).map(([model, n]) => (
                <small key={model}>
                  {model} · {compact(n)}
                </small>
              ))}
              {p.tokenError && <small>{p.tokenError}</small>}
              {p.error && <small>{p.error}</small>}
              {p.windows?.map((w) => (
                <small key={w.id}>
                  {[w.label, w.scope].filter(Boolean).join(' · ')} · {Math.round(w.used)}% used
                  {w.resets ? ' · ' + resets(w.resets) : ''}
                </small>
              ))}
              {p.windows && !p.windows.length && <small>No limits reported</small>}
            </div>
          ))}
      </div>
    )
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
      {accounts && <PlanLimits />}
      {!usage &&
        ui.hosted.map((row) => (
          <button
            key={row.instance}
            disabled={!row.ready}
            title={[row.label, row.cwd, row.instance].join('\n')}
            aria-current={row.local === ui.p?.content.active}
            onClick={() => ui.openHosted(row)}
          >
            <AgentLabel agent={{ name: row.provider, status: 'working' }} />
            <small>
              {row.shell && row.label === row.provider
                ? row.cwd.split('/').filter(Boolean).at(-1) || '/'
                : row.label}{' '}
              · {row.status}
            </small>
          </button>
        ))}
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
      {(usage || !ui.hosted.length) && !ui.agents.some((x) => !usage || thread(x.t.id)?.tokens) && (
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
  if (name === 'Agent sessions')
    return (
      <SessionPanel
        ui={ui}
        tab={tab}
        hosted={ui.hosted.length ? <People ui={{ ...ui, agents: [] }} /> : null}
      />
    )
  const files = name === 'File browser'
  return (
    <section className="project-panel">
      <div className="row">
        {files ? (
          <div className="grow file-heading">
            <strong>Files</strong>
            <small title={tab.kind.cwd}>{tab.kind.cwd}</small>
          </div>
        ) : (
          <strong className="grow">{name}</strong>
        )}
        {name === 'Worktrees' && (
          <Tool
            name="plus"
            label="New worktree"
            run={() => ui.ask('New branch', '', (branch) => change('addTree', { branch }))}
          />
        )}
        <Tool name="reset" label="Refresh" run={reload} />
        <Tool name="x" label={'Close ' + name} run={() => ui.toggle(name)} />
      </div>
      {error && <p className="warning">{error}</p>}
      {files ? (
        <Files
          key={tab.kind.cwd}
          path={tab.kind.cwd}
          ui={{ ...ui, revision, reload }}
          request={request}
        />
      ) : (
        <div className="panel-scroll">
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
        </div>
      )}
    </section>
  )
}
// GTK lists detected chat agents in this order (chat_runtime.rs).
const chatAgents = [
  ['codex', 'Codex'],
  ['claude', 'Claude'],
  ['opencode', 'OpenCode'],
  ['gemini', 'Gemini'],
  ['agy', 'Antigravity'],
]
// GTK's Access menus (chat_runtime codex.rs, claude.rs). Full Access needs a confirmation.
const accessChoices = {
  codex: [
    ['read-only', 'Read-only', 'Read files. Write and elevation requests are disabled.'],
    [
      'workspace',
      'Workspace',
      'Write in the working directory. Other actions can request approval.',
    ],
    ['full-access', 'Full Access', 'Run with full filesystem and network access for this chat.'],
  ],
  claude: [
    ['default', 'Ask', "Use Claude's permission rules and ask for tools that require approval."],
    ['plan', 'Plan', 'Explore files and prepare a plan.'],
    ['acceptEdits', 'Accept edits', "Allow file edits under Claude's rules. Other tools may ask."],
    ['bypassPermissions', 'Full Access', 'Bypass Claude permission prompts for this session.'],
  ],
}
const elevated = ['full-access', 'bypassPermissions']
// New Agent asks first whether to chat or run the CLI (new_agent.rs).
function AgentChoice({ chat, cli, close, toast, workspace }) {
  return (
    <div>
      <p>
        {workspace
          ? 'Chat with the agent in a new workspace, or run its CLI in a terminal tab.'
          : 'Work with the agent in a chat, or run its CLI in a terminal tab.'}
      </p>
      <div className="actions">
        <button type="button" onClick={close}>
          Cancel
        </button>
        <button type="button" onClick={cli}>
          Terminal (CLI)
        </button>
        <button
          className="ok"
          type="button"
          autoFocus
          onClick={() => (chat ? chat() : (close(), toast('Select a local pane to add a chat.')))}
        >
          Chat
        </button>
      </div>
    </div>
  )
}
// Add Chat, as new_chat.rs: detected agents and a checked working directory.
function ChatPicker({ open, close, cwd }) {
  const [agents, setAgents] = useState(null)
  const [name, setName] = useState('')
  const [path, setPath] = useState(cwd || '')
  const [directory, setDirectory] = useState(undefined)
  const [model, setModel] = useState('')
  const [effort, setEffort] = useState('')
  const [access, setAccess] = useState('')
  const [allowed, setAllowed] = useState(false)
  const accesses = accessChoices[name] || []
  const chosen = accesses.find(([key]) => key === access)
  const confirm = elevated.includes(access)
  const badModel = !!model && !/^[a-zA-Z0-9][a-zA-Z0-9_./:-]{0,99}$/.test(model)
  useEffect(() => {
    setAccess('')
    setEffort((old) => (old === 'xhigh' && name !== 'codex' ? '' : old))
  }, [name])
  useEffect(() => setAllowed(false), [access])
  useEffect(() => {
    let live = true
    window.flowmux
      .service({ op: 'chatAgents' })
      .then((labels) => {
        if (!live) return
        const found = chatAgents.filter(([, label]) => labels.includes(label))
        setAgents(found)
        setName((old) => old || found[0]?.[0] || '')
      })
      .catch(() => live && setAgents([]))
    return () => {
      live = false
    }
  }, [])
  useEffect(() => {
    let live = true
    setDirectory(undefined)
    const timer = setTimeout(
      () =>
        window.flowmux
          .service({ op: 'chatDirectory', path, initial: cwd })
          .then((dir) => live && setDirectory(dir))
          .catch(() => live && setDirectory(null)),
      300,
    )
    return () => {
      live = false
      clearTimeout(timer)
    }
  }, [path])
  const status =
    agents === null
      ? 'Finding chat agents…'
      : !agents.length
        ? 'No chat agents available'
        : directory === undefined
          ? 'Checking working directory…'
          : directory === null
            ? 'Choose an existing working directory.'
            : badModel
              ? 'Enter a valid model name.'
              : ''
  const ready = !!name && !!directory && !badModel && (!confirm || allowed)
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault()
        if (!ready) return
        close()
        open(name, directory, { model, effort, access })
      }}
    >
      <div className="row picker">
        <label htmlFor="provider">Agent</label>
        <select
          id="provider"
          value={name}
          disabled={!agents?.length}
          onChange={(e) => setName(e.target.value)}
        >
          {(agents || []).map(([key, label]) => (
            <option key={key} value={key}>
              {label}
            </option>
          ))}
        </select>
      </div>
      <div className="row picker">
        <input
          aria-label="Working directory"
          placeholder="Working directory"
          value={path}
          onChange={(e) => setPath(e.target.value)}
        />
      </div>
      <div className="row picker">
        <label htmlFor="chat-model">Model</label>
        <input
          id="chat-model"
          placeholder="Agent default"
          value={model}
          onChange={(e) => setModel(e.target.value.trim())}
        />
      </div>
      <div className="row picker">
        <label htmlFor="chat-effort">Reasoning effort</label>
        <select id="chat-effort" value={effort} onChange={(e) => setEffort(e.target.value)}>
          <option value="">Agent default</option>
          {['low', 'medium', 'high', ...(name === 'codex' ? ['xhigh'] : [])].map((level) => (
            <option key={level} value={level}>
              {level[0].toUpperCase() + level.slice(1)}
            </option>
          ))}
        </select>
      </div>
      {accesses.length > 0 && (
        <div className="row picker">
          <label htmlFor="chat-access">Access</label>
          <select id="chat-access" value={access} onChange={(e) => setAccess(e.target.value)}>
            <option value="">Agent default</option>
            {accesses.map(([key, label]) => (
              <option key={key} value={key}>
                {label}
              </option>
            ))}
          </select>
        </div>
      )}
      {chosen && <p className="picker-status">{chosen[2]}</p>}
      {confirm && (
        <label className="row picker">
          <input type="checkbox" checked={allowed} onChange={(e) => setAllowed(e.target.checked)} />
          Allow this access for this chat
        </label>
      )}
      {status && <p className="picker-status">{status}</p>}
      <div className="actions">
        <button type="button" onClick={close}>
          Cancel
        </button>
        <button className="ok" type="submit" disabled={!ready}>
          Start Chat
        </button>
      </div>
    </form>
  )
}
export function AgentPicker({ mode, open, openChat, cwd, close, toast, workspace, retitle }) {
  const [step, setStep] = useState(mode)
  const [name, setName] = useState('codex')
  if (step === 'ask')
    return (
      <AgentChoice
        chat={openChat && (() => (setStep('chat'), retitle?.()))}
        cli={() => setStep('cli')}
        close={close}
        toast={toast}
        workspace={workspace}
      />
    )
  if (step === 'chat') return <ChatPicker open={openChat || open} close={close} cwd={cwd} />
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
          {['codex', 'claude', 'gemini', 'opencode'].map((provider) => (
            <option key={provider} value={provider}>
              {provider}
            </option>
          ))}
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
