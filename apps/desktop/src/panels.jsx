// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useRef, useState } from 'react'
import { roleSettings } from './orchestrator'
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
// GTK's usage_bar_pins: None keeps the automatic footer, a list pins windows.
const pinKeys = {
  Claude: 'claude',
  Codex: 'codex',
  'Gemini CLI': 'gemini',
  Antigravity: 'antigravity',
}
const pinOf = (w) => ({
  source_id: w.id,
  label: w.label,
  scope: w.scope ?? null,
  duration_minutes: null,
})
const pinned = (pins, w) =>
  (pins || []).some((pin) =>
    pin.source_id
      ? pin.source_id === w.id
      : pin.label === w.label && (pin.scope ?? null) === (w.scope ?? null),
  )
// A missing selection follows GTK's automatic windows. An explicit [] hides this provider.
function selectedPins(options, name, windows = []) {
  const saved = options.usage_bar_pins?.[pinKeys[name]]
  if (saved != null) return saved
  const valid = windows.filter((w) => Number.isFinite(w.used) && w.used >= 0)
  const highest = (matches) =>
    valid.filter(matches).reduce((best, w) => (!best || w.used > best.used ? w : best), null)
  const weekly = (w) => w.label === 'Weekly'
  const slots = []
  if (name === 'Codex' || name === 'Claude') {
    slots.push(highest((w) => w.label === '5 hours'))
    const all = name === 'Claude' && highest((w) => weekly(w) && !w.scope)
    slots.push(all || highest(weekly))
    if (name === 'Claude') slots.push(highest((w) => weekly(w) && w.scope === 'Fable'))
    if (!slots.some(Boolean))
      slots.push(highest((w) => w.scope === (name === 'Claude' ? 'Extra usage' : 'Individual')))
  }
  if (!slots.some(Boolean)) slots.push(highest(() => true))
  return [...new Set(slots.filter(Boolean))].map(pinOf)
}
function togglePin(options, name, windows, w, on) {
  const key = pinKeys[name]
  const old = selectedPins(options, name, windows)
  const next = old.filter((pin) => !pinned([pin], w))
  if (on) next.push(pinOf(w))
  service({
    op: 'options',
    options: { usage_bar_pins: { ...options.usage_bar_pins, [key]: next } },
  }).catch(() => {})
}
export function PinnedLimits({ options, plans, setPlans }) {
  useEffect(() => {
    let live = true
    const load = () =>
      service({ op: 'planLimits', refresh: false })
        .then((data) => live && setPlans(data))
        .catch(() => {})
    load()
    const timer = setInterval(load, 300000)
    return () => {
      live = false
      clearInterval(timer)
    }
  }, [])
  if (!plans) return null
  return Object.keys(pinKeys).flatMap((name) => {
    const windows = plans[name]?.windows || []
    const pins = selectedPins(options, name, windows)
    if (name === 'Gemini CLI' && !pins.length && options.usage_bar_pins?.gemini == null && plans[name]?.today > 0)
      return <span key={name} className="pinned-limit">{name} · {compact(plans[name].today)} tokens today</span>
    return windows
      .filter((w) => Number.isFinite(w.used) && w.used >= 0 && pinned(pins, w))
      .map((w) => {
        const text = [name, w.label, w.scope].filter(Boolean).join(' · ')
        return (
          <span className="pinned-limit" data-provider={name} key={name + w.id} title={text}>
            <strong>{name}</strong>
            <small>
              {Math.round(w.used)}% {w.scope || w.label}
              {w.resets ? ' · ' + resets(w.resets) : ''}
            </small>
            <progress max="100" value={w.used} aria-label={text} />
          </span>
        )
      })
  })
}
const two = (n) => String(n).padStart(2, '0')
const hours = (d) => two(d.getHours()) + ':' + two(d.getMinutes())
function resetDetail(at) {
  const d = new Date(at)
  const date =
    d.toDateString() === new Date().toDateString()
      ? 'today at '
      : 'at ' + two(d.getMonth() + 1) + '/' + two(d.getDate()) + ' '
  return resets(at) + ' · Resets ' + date + hours(d)
}
export function UsagePopover({ options, plans, setPlans, close }) {
  const ref = useRef(null)
  const accounts = useAccountDetails()
  React.useLayoutEffect(() => {
    const panel = ref.current
    const doc = panel.ownerDocument
    const win = doc.defaultView
    const anchor = doc.querySelector('button[aria-label="AI usage"]')
    const position = () => {
      const bounds = anchor?.getBoundingClientRect()
      const bottom = Math.max(8, win.innerHeight - (bounds?.top || win.innerHeight) + 5)
      panel.style.bottom = bottom + 'px'
      panel.style.maxHeight = Math.max(80, win.innerHeight - bottom - 8) + 'px'
      panel.style.left =
        Math.max(6, Math.min(bounds?.left || 6, win.innerWidth - panel.offsetWidth - 6)) + 'px'
    }
    // Associate the invoker so a second press doesn't light-dismiss the
    // popover on pointerdown and reopen it on click.
    if (anchor) anchor.popoverTargetElement = panel
    const previous = doc.activeElement
    panel.showPopover()
    position()
    const observer = new ResizeObserver(position)
    if (anchor) observer.observe(anchor)
    win.addEventListener('resize', position)
    return () => {
      if (anchor) anchor.popoverTargetElement = null
      if (panel.contains(doc.activeElement)) previous?.focus({ preventScroll: true })
      observer.disconnect()
      win.removeEventListener('resize', position)
    }
  }, [])
  const [busy, setBusy] = useState(false)
  const [, tick] = useState(0)
  const live = useRef(true)
  // As in GTK, a failed provider is read again only when the user asks.
  const load = (refresh) => {
    setBusy(true)
    service({ op: 'planLimits', refresh })
      .then((data) => live.current && setPlans(data))
      .catch(() => {})
      .finally(() => live.current && setBusy(false))
  }
  useEffect(() => {
    live.current = true
    load(false)
    const clock = setInterval(() => tick((n) => n + 1), 15000)
    return () => {
      clearInterval(clock)
      live.current = false
    }
  }, [])
  return (
    <div
      ref={ref}
      popover="auto"
      className="usage-popover"
      role="dialog"
      aria-label="AI Usage"
      onToggle={(e) => {
        if (e.newState === 'closed') close()
      }}
    >
      <div className="row">
        <strong className="grow" title={accounts} aria-description={accounts}>
          AI Usage
        </strong>
        <Tool
          name="bottom"
          label="Show bar"
          pressed={options.usage_bar_enabled !== false}
          run={() =>
            service({
              op: 'options',
              options: { usage_bar_enabled: options.usage_bar_enabled === false },
            })
          }
        />
        <Tool name="refresh" label="Refresh usage" run={busy ? null : () => load(true)} />
        {busy && <span className="usage-spinner" role="status" aria-label="Refreshing usage" />}
      </div>
      <div className="plan-limits" aria-busy={busy}>
        {Object.entries(plans || {})
          .filter(([, p]) => p && typeof p === 'object')
          .map(([name, p]) => (
            <div key={name} data-provider={name}>
              <div className="row">
                <strong className="grow">{name}</strong>
                {plans.at && (p.windows || p.today != null || p.lifetime != null || p.byModel) && (
                  <small>Updated {hours(new Date(plans.at))}</small>
                )}
              </div>
              {p.today != null && <div>Tokens today {compact(p.today)}</div>}
              {p.lifetime != null && <div>Lifetime tokens {compact(p.lifetime)}</div>}
              {Object.entries(p.byModel || {}).map(([model, n]) => (
                <div key={model}>
                  {model} · {compact(n)} tokens today
                </div>
              ))}
              {p.tokenError && <small>{p.tokenError}</small>}
              {p.error && p.error !== p.tokenError && <small>{p.error}</small>}
              {p.windows?.map((w) => (
                <small key={w.id}>
                  <span className="row">
                    <span className="grow">
                      {[
                        w.label,
                        w.scope || (name === 'Claude' && w.label === 'Weekly' && 'All models'),
                      ]
                        .filter(Boolean)
                        .join(' · ')}
                    </span>
                    <b>{Math.round(w.used * 10) / 10}%</b>
                    {pinKeys[name] && (
                      <Tool
                        name="pin"
                        label="Pin to usage bar"
                        pressed={pinned(selectedPins(options, name, p.windows), w)}
                        run={(e) =>
                          togglePin(options, name, p.windows, w, e.currentTarget.ariaPressed !== 'true')
                        }
                      />
                    )}
                  </span>
                  <progress
                    max="100"
                    value={w.used}
                    aria-label={[name, w.label, w.scope].filter(Boolean).join(' · ')}
                  />
                  {w.resets ? <span>{resetDetail(w.resets)}</span> : null}
                </small>
              ))}
              {p.windows && !p.windows.length && <small>No rate limit data</small>}
              {!p.windows &&
                p.today == null &&
                p.lifetime == null &&
                !p.byModel &&
                !p.error &&
                !p.tokenError && <small>{busy ? 'Loading usage…' : 'No usage data'}</small>}
            </div>
          ))}
        {!plans && <small>{busy ? 'Loading usage…' : 'No usage data'}</small>}
      </div>
    </div>
  )
}
// Keep the account breakdown accessible without adding a desktop-only card.
function useAccountDetails() {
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
  if (!rows.length) return
  return rows
    .map((row) => {
      const price =
        row.missing && !row.cost
          ? 'Cost unavailable'
          : '$' + row.cost.toFixed(4) + (row.missing ? ' (partial)' : '')
      return [
        row.provider,
        row.account,
        (row.input + row.output).toLocaleString() + ' tokens',
        row.input.toLocaleString() + ' in',
        row.output.toLocaleString() + ' out',
        price,
      ].join(' · ')
    })
    .join('\n')
}
export function People({ ui, usage = false }) {
  return (
    <div className="people">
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
                : statusText[agent.retry || agent.status]}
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
  // GTK refuses to remove a worktree that tabs still use, and asks again
  // before forcing the removal of a dirty one (window/worktrees.rs).
  const removeTree = async (t) => {
    try {
      await request('checkTree', { path: t.path })
    } catch (e) {
      return fail(e.message)
    }
    ui.confirm(
      'Remove worktree?',
      'The checkout directory will be removed. Its Git branch will be kept.',
      async () => {
        try {
          await request('removeTree', { path: t.path })
          reload()
        } catch (e) {
          if (!/--force/.test(e.message)) return fail(e.message)
          const reason = e.message.match(/fatal: (.*)/)?.[1]
          ui.confirm(
            'Force remove dirty worktree?',
            (reason ? reason + '. ' : '') +
              'Tracked and untracked changes in this checkout will be lost. The branch will be kept.',
            () => change('removeTree', { path: t.path, force: true }),
            'Force Remove',
          )
        }
      },
    )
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
              {!t.locked && <Tool label="Remove worktree" name="x" run={() => removeTree(t)} />}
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
  ['cline', 'Cline'],
  ['agy', 'Antigravity'],
]
export const chatProviders = (labels) =>
  chatAgents.filter(([, label]) => labels.includes(label)).map(([key]) => key)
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
          data-default
          onClick={() => (chat ? chat() : (close(), toast('Select a local pane to add a chat.')))}
        >
          Chat
        </button>
      </div>
    </div>
  )
}
// The fields a catalog offers, keeping earlier choices where they still apply,
// as GTK's ChatSetupOptions::new does with the previous fields.
function setupFields(catalog, prior) {
  const models = catalog.models || []
  const keep = (list, id) => (list.some((c) => (c.id ?? c) === id) ? id : null)
  const model =
    keep(models, prior?.model) ??
    catalog.preferredModel ??
    (models.find((m) => m.default) || models[0])?.id ??
    ''
  const selected = models.find((m) => m.id === model)
  const efforts = selected?.managesEffort
    ? []
    : selected?.efforts?.length
      ? selected.efforts
      : catalog.efforts || []
  const choices = catalog.access?.choices || []
  const access = keep(choices, prior?.access) ?? catalog.access?.current ?? choices[0]?.id ?? ''
  return {
    catalog,
    model,
    orchestrator: roleSettings(catalog, model, prior?.orchestrator),
    effort: (prior?.model === model && keep(efforts, prior?.effort)) || '',
    access,
    allowed: !!prior?.allowed && prior.access === access,
  }
}
const sameChoices = (a, b) =>
  JSON.stringify([a.models, a.efforts, a.access, a.preferredModel, a.orchestrator]) ===
  JSON.stringify([b.models, b.efforts, b.access, b.preferredModel, b.orchestrator])
// Add Chat, as new_chat.rs: detected agents, a checked working directory and
// the agent's own models, reasoning levels and access modes.
function ChatPicker({ open, close, cwd, fail }) {
  const [agents, setAgents] = useState(null)
  const [name, setName] = useState('')
  const [path, setPath] = useState(cwd || '')
  const [directory, setDirectory] = useState(undefined)
  const [fields, setFields] = useState(null)
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(false)
  const [attempt, setAttempt] = useState(0)
  const opened = useRef(Date.now()).current
  useEffect(() => {
    let live = true
    window.flowmux
      .service({ op: 'chatAgents' })
      .then((labels) => {
        if (!live) return
        const found = chatAgents.filter(([, label]) => labels.includes(label))
        // GTK closes the dialog and explains when no agent can chat.
        if (!found.length) {
          close()
          return fail(
            'No chat agents available',
            'Install or update a supported agent CLI on this machine to start a chat.',
          )
        }
        setAgents(found)
        setName((old) => old || found[0][0])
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
      window.flowmux.platform === 'win32' && path === (cwd || '') ? 0 : 300,
    )
    return () => {
      live = false
      clearTimeout(timer)
    }
  }, [path])
  useEffect(() => {
    setFields(null)
    setError('')
    if (!name || !directory) return
    let live = true
    const request = { op: 'chatCatalog', provider: name, cwd: directory }
    setLoading(true)
    // A catalog read earlier for this folder shows at once; the agent is asked again.
    window.flowmux.service({ ...request, cached: true }).then((cached) => {
      if (live && cached) {
        setFields((old) => old || setupFields(cached))
        setLoading(false)
      }
    })
    window.flowmux
      .service(request)
      .then((catalog) => {
        if (!live) return
        setFields((old) =>
          old && sameChoices(old.catalog, catalog) ? old : setupFields(catalog, old),
        )
        // On Windows only query the selected CLI. Keep GTK's preload on Unix.
        if (window.flowmux.platform === 'win32') return
        window.flowmux.service({
          op: 'warmChatCatalogs',
          cwd: directory,
          providers: (agents || []).map(([key]) => key).filter((key) => key !== name),
          since: opened,
        })
      })
      .catch((e) => live && setError(e.message || 'The agent connection ended during setup.'))
      .finally(() => live && setLoading(false))
    return () => {
      live = false
    }
  }, [name, directory, attempt])
  const set = (change) => setFields((old) => ({ ...old, ...change }))
  const catalog = fields?.catalog
  const models = catalog?.models || []
  const selected = models.find((m) => m.id === fields?.model)
  const efforts = selected?.managesEffort
    ? []
    : selected?.efforts?.length
      ? selected.efforts
      : catalog?.efforts || []
  const accesses = catalog?.access?.choices || []
  const chosen = accesses.find((c) => c.id === fields?.access)
  const status =
    agents === null
      ? 'Finding chat agents…'
      : !agents.length
        ? 'No chat agents available'
        : directory === undefined
          ? 'Checking working directory…'
          : directory === null
            ? 'Choose an existing working directory.'
            : fields
              ? !models.length && !efforts.length && !accesses.length
                ? 'This agent uses its configured defaults.'
                : ''
              : error || 'Loading agent settings…'
  const spinning = agents === null || directory === undefined || (!!directory && !fields && !error)
  const ready =
    !!name &&
    !!directory &&
    !!fields &&
    (!efforts.length || !!fields.effort) &&
    (!chosen?.elevated || fields.allowed)
  // The agent's own default model is its configured one; leave it unset.
  const roles = fields?.orchestrator
  const model = selected?.default && !roles ? '' : fields?.model
  const planners = catalog?.orchestrator?.planner
  const mainPlanner = planners?.find((p) => p.preferred) || planners?.[0]
  return (
    <form
      className="chat-setup"
      onSubmit={(e) => {
        e.preventDefault()
        if (!ready) return
        close()
        open(name, directory, {
          model,
          effort: fields.effort,
          orchestrator: roles,
          access: fields.access,
          // Add Chat's confirmation covers the first message, as in GTK.
          allowedAccess: chosen?.elevated && fields.allowed ? fields.access : undefined,
          catalog,
        })
      }}
    >
      {status && (
        <div className="chat-feedback" role="status">
          {spinning && <span className="chat-spinner" aria-hidden="true" />}
          <span>{status}</span>
        </div>
      )}
      {!!agents?.length && (
        <select
          id="provider"
          aria-label="AI agent"
          value={name}
          onChange={(e) => setName(e.target.value)}
        >
          {agents.map(([key, label]) => (
            <option key={key} value={key}>
              {label}
            </option>
          ))}
        </select>
      )}
      <input
        aria-label="Working directory"
        placeholder="Working directory"
        value={path}
        onChange={(e) => setPath(e.target.value)}
      />
      {fields && models.length > 0 && (
        <>
          <label htmlFor="chat-model">Model</label>
          <select
            id="chat-model"
            value={roles ? mainPlanner.id : fields.model}
            onChange={(e) =>
              set({
                model: e.target.value,
                effort: '',
                orchestrator: roleSettings(catalog, e.target.value),
              })
            }
          >
            {mainPlanner && <option value={mainPlanner.id}>Orchestrator</option>}
            {models
              .filter((m) => !planners?.some((p) => p.id === m.id))
              .map((m) => (
                <option key={m.id} value={m.id} title={m.description}>
                  {m.label}
                </option>
              ))}
          </select>
        </>
      )}
      {roles &&
        ['planner', 'executor'].map((role) => {
          const label = role === 'planner' ? 'Planner' : 'Executor'
          const choices = catalog.orchestrator[role]
          const active = choices.find((m) => m.levels.some((v) => v.id === roles[role]))
          const change = (value, model = fields.model) =>
            set({ model, orchestrator: { ...roles, [role]: value } })
          return (
            <div className="chat-role" key={role}>
              <label htmlFor={'chat-' + role}>{label}</label>
              <select
                id={'chat-' + role}
                value={active.id}
                onChange={(e) => {
                  const next = choices.find((m) => m.id === e.target.value)
                  change(next.current, role === 'planner' ? next.id : fields.model)
                }}
              >
                {choices.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.label}
                  </option>
                ))}
              </select>
              <select
                aria-label={label + ' effort'}
                id={'chat-' + role + '-effort'}
                value={roles[role]}
                onChange={(e) => change(e.target.value)}
              >
                {active.levels.map((v) => (
                  <option key={v.id} value={v.id}>
                    {v.label}
                  </option>
                ))}
              </select>
            </div>
          )
        })}
      {fields && efforts.length > 0 && (
        <>
          <label htmlFor="chat-effort">Reasoning effort</label>
          <select
            id="chat-effort"
            value={fields.effort}
            onChange={(e) => set({ effort: e.target.value })}
          >
            <option value="" disabled>
              Choose reasoning effort
            </option>
            {efforts.map((level) => (
              <option key={level} value={level}>
                {level}
              </option>
            ))}
          </select>
        </>
      )}
      {fields && accesses.length > 0 && (
        <>
          <label htmlFor="chat-access">Access</label>
          <select
            id="chat-access"
            value={fields.access}
            onChange={(e) => set({ access: e.target.value, allowed: false })}
          >
            {accesses.map((c) => (
              <option key={c.id} value={c.id}>
                {c.label}
              </option>
            ))}
          </select>
          {chosen?.description && <p className="chat-access-detail">{chosen.description}</p>}
          {chosen?.elevated && (
            <label className="chat-confirm">
              <input
                type="checkbox"
                checked={fields.allowed}
                onChange={(e) => set({ allowed: e.target.checked })}
              />
              Allow this access for this chat
            </label>
          )}
        </>
      )}
      {error && !loading && (
        <button type="button" className="chat-retry" onClick={() => setAttempt((n) => n + 1)}>
          Retry loading settings
        </button>
      )}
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
export function AgentPicker({ mode, open, openChat, cwd, close, toast, fail, workspace, retitle }) {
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
  if (step === 'chat')
    return <ChatPicker open={openChat || open} close={close} cwd={cwd} fail={fail} />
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
          {['codex', 'claude', 'gemini', 'opencode', 'agy', 'cline'].map((provider) => (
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
