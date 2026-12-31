// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState } from 'react'
import { autoFocusColor, focusColor, focusOpacity, palette, themes, zoomSteps } from './themes'
import { defaultPoints, zoomChoices } from '../display.cjs'
import {
  composing,
  parse,
  parseList,
  format,
  label,
  fromEvent,
  reservedBy,
  conflict,
} from '../accelerators.cjs'
import { Icon } from './icons'
import { FontPicker } from './font-picker'
import { installing, installed } from './sidebar'
const mac = window.flowmux.platform === 'darwin'
export const shortcuts = FLOWMUX_SHORTCUTS
const editable = (id) => id !== 'copy' && id !== 'paste'
function binding([id, , other, apple], options) {
  const custom = editable(id) && options.keybindings?.[id]
  return Array.isArray(custom) ? custom : [mac ? apple : other]
}
let previous, accelerators
function resolve(opt) {
  if (previous !== opt) {
    previous = opt
    const hints = {},
      actions = new Map()
    for (const row of shortcuts) {
      const parsed = binding(row, opt).map(parse).filter(Boolean)
      hints[row[0]] = parsed.map((x) => label(x, mac)).join(', ')
      for (const item of parsed) {
        const key = format(item)
        if (!actions.has(key)) actions.set(key, row[0])
      }
    }
    accelerators = { hints, actions }
  }
  return accelerators
}
export const hints = (opt) => resolve(opt).hints
// Copy and paste stay with the page or editor that has focus.
export const appKeys = (opt) =>
  [...resolve(opt).actions].filter(([, id]) => editable(id)).map(([key]) => key)
export function shortcut(e, opt) {
  const key = fromEvent(e)
  if (key) return resolve(opt).actions.get(format(key))
}
function Modal({ title, close, onKeyDown, children }) {
  const ref = React.useRef()
  React.useLayoutEffect(() => {
    const dialog = ref.current
    dialog.showModal()
    dialog.querySelector('input')?.select()
    return () => dialog.close()
  }, [])
  return (
    <dialog
      className="option-modal"
      ref={ref}
      aria-label={title}
      onCancel={(e) => {
        e.stopPropagation()
        e.preventDefault()
        close()
      }}
      onKeyDown={onKeyDown}
    >
      <h2>{title}</h2>
      {children}
    </dialog>
  )
}
function About({ close }) {
  const [version, setVersion] = useState('')
  React.useEffect(() => {
    window.flowmux.service({ op: 'version' }).then(setVersion)
  }, [])
  return (
    <Modal title="About" close={close}>
      <p>Flowmux - Agent Workflow Multiplexer Terminal</p>
      <p>
        Maintained by JSUYA (Junsu Choi).
        <button
          type="button"
          className="about-link"
          onClick={() => window.flowmux.service({ op: 'projectHome' })}
        >
          https://github.com/flowmux-ai/flowmux
        </button>
      </p>
      <p>Flowmux v{version}</p>
      <div className="actions">
        <button className="ok" onClick={close}>
          OK
        </button>
      </div>
    </Modal>
  )
}
function EditShortcut({ row, options, save, close }) {
  const [id, name] = row
  const defaults = binding(row, {}).join(', ')
  const [value, setValue] = useState(() => binding(row, options).join(', '))
  const [error, fail] = useState('')
  const [recording, record] = useState(false)
  const taken = value
    .split(',')
    .map((x) => parse(x.trim()))
    .filter(Boolean)
    .map((x) => [x, reservedBy(x, window.flowmux.platform)])
    .filter(([, reason]) => reason)
    .map(([x, reason]) => label(x, mac) + ' ' + reason)
  function edit(text) {
    setValue(text)
    fail('')
  }
  function capture(e) {
    e.stopPropagation()
    e.preventDefault()
    if (e.key === 'Escape') {
      record(false)
      return
    }
    if (
      e.repeat ||
      ['Control', 'Alt', 'Shift', 'Meta', 'Dead', 'Process', 'Unidentified'].includes(e.key) ||
      composing(e)
    )
      return
    const key = fromEvent(e.nativeEvent)
    if (key) edit(format(key))
    else fail('Use Ctrl, Alt or a system modifier with a printable key.')
    record(false)
  }
  async function accept() {
    try {
      const values = parseList(value)
      // Reject a key another action owns instead of letting one of them go dead.
      const clash = conflict(
        values,
        shortcuts.filter(([other]) => other !== id).map((r) => [r[1], binding(r, options)]),
      )
      if (clash) {
        fail(label(clash.item, mac) + ' is already used by ' + clash.owner + '.')
        return
      }
      await save({ keybindings: { [id]: values.join(', ') === defaults ? null : values } })
      close()
    } catch (err) {
      fail(err.message)
    }
  }
  return (
    <Modal title={'Edit shortcut: ' + name} close={close}>
      <p>Use GTK accelerator syntax. Comma-separate to bind several keys. Empty means unbind.</p>
      <input
        aria-label={name}
        value={value}
        placeholder="Unbound"
        onChange={(e) => edit(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && !composing(e)) {
            e.preventDefault()
            accept()
          }
        }}
      />
      {error && (
        <p role="alert" className="warning">
          {error}
        </p>
      )}
      {taken.length > 0 && (
        <p role="status" className="warning">
          {taken.join('. ') + '. Flowmux may never receive it.'}
        </p>
      )}
      <div className="row option-buttons">
        <button onClick={() => record(true)}>Capture key…</button>
        <button onClick={() => edit(defaults)}>Reset</button>
        <button onClick={() => edit('')}>Unbind</button>
        <span className="grow" />
        <button onClick={close}>Cancel</button>
        <button className="ok" onClick={accept}>
          OK
        </button>
      </div>
      {recording && (
        <Modal title="Press a shortcut" close={() => record(false)} onKeyDown={capture}>
          <p>
            Press the key combination you want to bind.
            <br />
            (Esc cancels.)
          </p>
        </Modal>
      )}
    </Modal>
  )
}
function Keybindings({ options, save, field }) {
  const [editing, setEditing] = useState(null)
  return (
    <>
      <p className="key-hint">
        Changes take effect immediately. Use GTK accelerator syntax (e.g. {'<Ctrl><Shift>c'}).
        Separate multiple shortcuts with commas. Leave the field blank to unbind an action.
      </p>
      <div className="key-list">
        {shortcuts
          .filter(([id]) => editable(id))
          .map((row) => {
            const [id, name] = row
            return (
              <div className="key-row" data-action={id} key={id}>
                <div className="grow">
                  {name}
                  <small>{id}</small>
                </div>
                <span>{binding(row, options).join(', ') || '(unbound)'}</span>
                <button aria-label={'Edit ' + name} onClick={() => setEditing(row)}>
                  Edit
                </button>
              </div>
            )
          })}
      </div>
      <div className="row option-buttons">
        <span className="grow" />
        <button className="danger" onClick={() => field('keybindings', {})}>
          Reset all keybindings to defaults
        </button>
      </div>
      {editing && (
        <EditShortcut row={editing} options={options} save={save} close={() => setEditing(null)} />
      )}
    </>
  )
}
// Commit a complete path or number, never a partial edit such as "C:" or "1" in "110".
function Entry({ name, value, field, ...props }) {
  function commit(e) {
    const target = e.currentTarget
    const valid = target.checkValidity()
    const next = target.type === 'number' ? target.valueAsNumber : target.value.trim()
    target.value = value
    if (valid && next !== value) field(name, next === '' ? null : next)
  }
  return (
    <input
      {...props}
      name={name}
      key={value}
      defaultValue={value}
      required={props.type === 'number'}
      onBlur={commit}
      onKeyDown={(e) => {
        if (composing(e)) return
        if (e.key === 'Enter') {
          e.preventDefault()
          commit(e)
          e.currentTarget.blur()
        }
        if (e.key === 'Escape' && e.currentTarget.value !== String(value)) {
          e.preventDefault()
          e.currentTarget.value = value
        }
      }}
    />
  )
}
function WindowsShell({ value, field }) {
  const cmd = window.flowmux.commandPrompt
  const [editing, edit] = useState(false)
  const preset = !value
    ? 'powershell'
    : String(value).toLowerCase() === cmd.toLowerCase() ? 'cmd' : 'custom'
  const custom = editing || preset === 'custom'
  return (
    <>
      <label>
        Default shell
        <select
          name="shell_preset"
          value={custom ? 'custom' : preset}
          onChange={(e) => {
            const next = e.target.value
            edit(next === 'custom')
            if (next !== 'custom') field('default_shell', next === 'cmd' ? cmd : null)
          }}
        >
          <option value="powershell">PowerShell (default)</option>
          <option value="cmd">Command Prompt (cmd.exe)</option>
          <option value="custom">Custom executable…</option>
        </select>
      </label>
      {custom && (
        <label>
          Shell path
          <Entry
            name="default_shell"
            placeholder="C:\path\to\shell.exe"
            value={value || ''}
            field={field}
          />
        </label>
      )}
    </>
  )
}
function SystemSettings({ section, release }) {
  const [skills, setSkills] = useState([]),
    [report, showReport] = useState([]),
    [team, setTeam] = useState({}),
    [notice, setNotice] = useState(''),
    [error, fail] = useState(''),
    [busy, check] = useState(false)
  async function query(op, update, args) {
    fail('')
    check(true)
    try {
      const result = await window.flowmux.service({ op, ...args })
      update?.(result)
    } catch (e) {
      fail(e.message)
    } finally {
      check(false)
    }
  }
  const scan = () => query('skills', setSkills)
  async function setupHooks(agent) {
    check(true)
    fail('')
    setNotice('')
    try {
      const { backups, skipped } = await window.flowmux.service({ op: 'setupHooks', agent })
      setNotice(
        (skipped
          ? agent + ' was not found. Install it, then set up hooks again.'
          : agent +
            ' hooks configured. Restart that CLI and ' +
            (agent === 'Codex'
              ? 'review /hooks in Codex, then Verify Codex hooks.'
              : 'review its hook permissions.')) +
          (backups.length ? ' Backup: ' + backups.join(', ') : ''),
      )
      setTeam(await window.flowmux.service({ op: 'checkTeam' }))
    } catch (e) {
      fail(e.message)
    } finally {
      check(false)
    }
  }
  async function manage(name, agent, action) {
    check(true)
    fail('')
    setNotice('')
    try {
      const paths = await window.flowmux.service({ op: 'manageSkill', name, agent, action })
      const message = action === 'remove' ? 'Removed' : 'Installed'
      setNotice(message + ' · ' + agent + (paths.length ? ' · Backup: ' + paths.join(', ') : ''))
      setSkills(await window.flowmux.service({ op: 'skills' }))
    } catch (e) {
      fail(e.message)
    } finally {
      check(false)
    }
  }
  React.useEffect(() => {
    if (section === 'Skills') scan()
  }, [section])
  // One hook action per agent, in its Team row when it has one.
  const teamAgents = skills.find((s) => s.name === 'flowmux-team')?.rows.map((r) => r.agent) || []
  const hookRow = (name, agent, hooks) =>
    !!hooks && (name === 'flowmux-team' || !teamAgents.includes(agent))
  return (
    <>
      {section === 'Update' ? (
        <>
          <h4>Software Update</h4>
          <p>
            {release.flatpak
              ? 'Flatpak installation. Install a newer Flowmux.flatpak bundle or update from your configured Flatpak remote.'
              : release.sourceRoot
              ? (release.canInstall ? 'Source installation. Download and install replaces it with the signed release. ' : 'Source installation. ') +
                'To rebuild instead, update the checkout to the desired revision first. Rebuilding runs ./install.sh from that folder.'
              : release.canInstall && release.inApp
              ? 'Download the signed release here. The next launch uses it.'
              : release.canInstall
              ? 'Download a signed Desktop installer and complete installation in your system installer.'
              : 'Use the release page for manual updates. Save your work and quit Flowmux before replacing the app.'}
          </p>
          {release.sourceRoot && <>
            <p style={{ overflowWrap: 'anywhere' }}>{release.sourceRoot}</p>
            <button type="button" disabled={busy || release.building}
              onClick={() => query('release', null, { action: 'rebuild' })}>
              {release.building ? 'Building…' : 'Build and install from source…'}
            </button>
            <output>{release.progress}</output>
          </>}
          <div className="update-rows">
            <div>
              Running version<small>v{release.running}</small>
            </div>
            <div className="row">
              <div>
                Update status
                <small role="status">
                  {release.checking
                    ? 'Checking for updates…'
                    : release.installing != null
                    ? installing(release)
                    : release.installed
                    ? installed(release)
                    : release.available
                      ? 'Flowmux v' + release.available + ' is available.'
                      : release.checked
                        ? 'You are using the latest version of Flowmux.'
                        : 'Check for updates to see if a newer version is available.'}
                </small>
              </div>
              <button
                type="button"
                disabled={busy || release.checking}
                aria-label="Refresh available updates"
                title="Refresh available updates"
                onClick={() => query('checkUpdates')}
              >
                <Icon name="refresh" />
              </button>
              {release.available && (
                <button
                  type="button"
                  disabled={busy || release.checking}
                  title="View release notes and downloads"
                  onClick={() =>
                    query('release', null, { action: 'open', target: release.available })
                  }
                >
                  Open release page
                </button>
              )}
            </div>
          </div>
          {release.canRollback && (
            <div className="row">
              {['install', 'rollback'].map((action) =>
                action === 'install' && !release.canInstall ? null : (
                  <button
                    key={action}
                    type="button"
                    disabled={busy || release.checking || release.installing != null}
                    onClick={() => {
                      setNotice('')
                      query(
                        'release',
                        (file) =>
                          typeof file === 'string' && file && setNotice('Opened the verified installer at ' + file),
                        { action, target: release.available },
                      )
                    }}
                  >
                    {action === 'install' ? 'Download and install…' : 'Roll back from file…'}
                  </button>
                ),
              )}
            </div>
          )}
          {notice && (
            <p role="status" style={{ overflowWrap: 'anywhere' }}>
              {notice}
            </p>
          )}
        </>
      ) : (
        <>
          <p>
            Choose a skill, then install it for the agents you use. Updates and removal preserve
            modified files in backups.
          </p>
          <p>
            Set up hooks preserves unrelated settings. Check Team setup reads registrations. Verify
            Codex hooks shows which events are enabled and trusted for the launch folder. Only Codex
            can grant trust.
          </p>
          <button type="button" disabled={busy} onClick={() => query('doctor', showReport)}>
            Run diagnostics
          </button>
          {report.map(({ title, entries }) => <details key={title} open className="doctor-report">
            <summary>{title}</summary>
            {entries.map(({ name, status, detail }, i) => <p key={i} style={{ overflowWrap: 'anywhere' }}>
              <strong>{name} · {status}</strong><br />{detail}
            </p>)}
          </details>)}
          {skills.map(({ name, rows, preview }) => (
            <div className="skill" key={name} data-skill={name}>
              <strong>{name === 'flowmux-browser' ? 'Flowmux CLI' : 'Flowmux Team'}</strong>
              <details>
                <summary>View skill instructions</summary>
                <pre>{preview}</pre>
              </details>
              {rows.map(({ agent, status, dir, installed, error, hooks }) => (
                <div className="row skill-agent" key={agent} data-agent={agent}>
                  <div className="grow" title={dir}>
                    {agent}
                    <small>
                      {error ||
                        (status === 'Install'
                          ? 'Not installed'
                          : status === 'Update'
                            ? 'Different or older version · Update keeps a backup'
                            : 'Up to date')}
                    </small>
                    {name === 'flowmux-team' && team[agent] && (
                      <small className="team-check">{team[agent]}</small>
                    )}
                    {hookRow(name, agent, hooks) && (
                      <small className="hook-path">Hooks: {hooks}</small>
                    )}
                  </div>
                  <button
                    type="button"
                    disabled={busy || !!error}
                    onClick={() =>
                      status === 'Up to date' ? scan() : manage(name, agent, 'install')
                    }
                  >
                    {status}
                  </button>
                  {hookRow(name, agent, hooks) && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => setupHooks(agent)}
                      title="Update this provider’s user hook settings and back up the existing file"
                    >
                      Set up hooks
                    </button>
                  )}
                  {installed && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => manage(name, agent, 'remove')}
                    >
                      Remove
                    </button>
                  )}
                </div>
              ))}
              {name === 'flowmux-team' && (
                <button
                  type="button"
                  disabled={busy}
                  title="Read enabled and trusted events from Codex app-server for the launch folder"
                  onClick={() => query('verifyCodexHooks', setNotice)}
                >
                  Verify Codex hooks
                </button>
              )}
              {name === 'flowmux-team' && (
                <button
                  type="button"
                  disabled={busy}
                  title="Check Python, agent commands and lifecycle hooks. Does not sign in or change settings."
                  onClick={() => query('checkTeam', setTeam)}
                >
                  Check Team setup
                </button>
              )}
            </div>
          ))}
          <button type="button" disabled={busy} onClick={scan}>
            Refresh status
          </button>
          {notice && (
            <p role="status" style={{ overflowWrap: 'anywhere' }}>
              {notice}
            </p>
          )}
        </>
      )}
      {error && <p className="warning">{error}</p>}
    </>
  )
}
function Opacity({ options, field }) {
  const disabled = autoFocusColor(options)
  const slider = React.useRef()
  const [preview, show] = useState(null)
  const value = focusOpacity(options)
  // The native change event fires at the end of a drag. Keep intermediate
  // values local so each pointer movement doesn't write the profile to disk.
  React.useEffect(() => {
    const node = slider.current
    function commit() {
      field('focus_border_opacity', node.valueAsNumber)
      show(null)
    }
    node.addEventListener('change', commit)
    return () => node.removeEventListener('change', commit)
  }, [field])
  return (
    <label>
      Focus border opacity (%)
      <span className="row opacity-picker">
        <input
          type="range"
          aria-label="Focus border opacity"
          ref={slider}
          min={0}
          max={100}
          disabled={disabled}
          value={preview ?? value}
          onChange={(e) => show(e.target.valueAsNumber)}
        />
        <Entry
          name="focus_border_opacity"
          aria-label="Focus border opacity (%)"
          type="number"
          field={field}
          value={preview ?? value}
          min={0}
          max={100}
          disabled={disabled}
        />
      </span>
    </label>
  )
}
const sections = {
  General: 'gear',
  Theme: 'swatches',
  Keybindings: 'keyboard',
  Update: 'refresh',
  Skills: 'term',
}
function AutoAllowAgents({ draft, field }) {
  const [available, setAvailable] = useState(null)
  React.useEffect(() => {
    let active = true
    window.flowmux.service({ op: 'chatAgents' }).then(
      (names) => active && setAvailable(names),
      () => active && setAvailable([]),
    )
    return () => {
      active = false
    }
  }, [])
  const selected = Array.isArray(draft.chat_auto_allow_agents)
    ? draft.chat_auto_allow_agents.filter((name) => typeof name === 'string')
    : []
  const names = [...new Set([...(available || []), ...selected])]
  return (
    <div className="auto-agents">
      Allow permission requests from:
      {names.map((name) => (
        <label key={name}>
          <input
            type="checkbox"
            name="chat_auto_allow_agents"
            value={name}
            checked={selected.includes(name)}
            onChange={(e) => field('chat_auto_allow_agent', { name, checked: e.target.checked })}
          />
          {name}
          {available && !available.includes(name) && ' (not available)'}
        </label>
      ))}
      {!available ? (
        <p>Checking which agents are available…</p>
      ) : (
        !names.length && <p>No agents are available for chat.</p>
      )}
    </div>
  )
}
// GTK's engine labels select a browser profile; pages still use Chromium.
function BrowserProfile({ draft, field }) {
  const engine = draft.default_browser_engine
  const kind = ['chrome', 'firefox', 'custom'].includes(engine?.kind) ? engine.kind : 'webkit'
  return (
    <>
      <label>
        Browser profile for new tabs
        <select
          name="default_browser_engine"
          value={kind}
          onChange={(e) =>
            field(
              'default_browser_engine',
              e.target.value === 'custom'
                ? { kind: 'custom', name: engine?.name || 'Custom' }
                : { kind: e.target.value },
            )
          }
        >
          <option value="webkit">Default</option>
          <option value="chrome">Chrome</option>
          <option value="firefox">Firefox</option>
          <option value="custom">Custom</option>
        </select>
      </label>
      {kind === 'custom' && (
        <label>
          Custom profile name
          <Entry
            name="default_browser_engine_name"
            value={engine?.name || ''}
            field={(_, name) =>
              field('default_browser_engine', { kind: 'custom', name: name ?? '' })
            }
          />
        </label>
      )}
    </>
  )
}
// GTK's Linux pane scopes. The terminal host applies them to new terminals.
function Isolation({ draft, field }) {
  return (
    <>
      <h4>Terminal and chat process isolation</h4>
      <label>
        Isolate terminal and chat processes
        <select
          name="process_isolation"
          value={draft.process_isolation === 'off' ? 'off' : 'auto'}
          onChange={(e) => field('process_isolation', e.target.value)}
        >
          <option value="auto">Automatic (systemd scope)</option>
          <option value="off">Off</option>
        </select>
      </label>
      <label>
        Fallback OOM score (0 to 1000)
        <Entry
          type="number"
          min={0}
          max={1000}
          name="child_oom_score_adj"
          value={draft.child_oom_score_adj ?? 500}
          field={field}
        />
      </label>
      {['pane_memory_high', 'pane_memory_max'].map((k) => (
        <label key={k}>
          {k === 'pane_memory_high' ? 'Tab memory high' : 'Tab memory max'}
          <Entry
            name={k}
            placeholder="No limit, e.g. 2G"
            value={draft[k] || ''}
            field={(name, value) => field(name, value || null)}
          />
        </label>
      ))}
      <p className="isolation-note">
        Limits apply separately to each new terminal and chat connection, including its child
        processes. Restart Flowmux after changing isolation. Requires systemd and cgroup v2.
      </p>
    </>
  )
}
export function Options({ options: draft, close, release }) {
  const [section, setSection] = useState('General')
  const [error, fail] = useState('')
  const [about, setAbout] = useState(false)
  const [importing, setImporting] = useState(false)
  async function gtkProfile(op) {
    setImporting(true)
    fail('')
    try {
      await window.flowmux.service({ op })
    } catch (e) {
      fail(e.message)
    } finally {
      setImporting(false)
    }
  }
  const save = (options) => window.flowmux.service({ op: 'options', options })
  const pending = React.useRef(null)
  function field(k, v) {
    fail('')
    const request = save({ [k]: v })
    pending.current = request
    request
      .catch((e) => fail(e.message))
      .finally(() => {
        if (pending.current === request) pending.current = null
      })
  }
  async function finish() {
    // A click on Close can also blur a freshly edited shell path.
    try {
      await pending.current
      close()
    } catch (e) {
      fail(e.message)
    }
  }
  async function reset() {
    try {
      await window.flowmux.service({ op: 'options', resetGeneral: true })
      close()
    } catch (e) {
      fail(e.message)
    }
  }
  const flag = (label, k, defaultValue = true) => (
    <label className="option-toggle">
      <input
        name={k}
        type="checkbox"
        role={
          [
            'persist_browser_session',
            'auto_resume_agent_sessions',
            'restore_terminal_scrollback',
          ].includes(k)
            ? undefined
            : 'switch'
        }
        checked={draft[k] ?? defaultValue}
        onChange={(e) => field(k, e.target.checked)}
      />
      {label}
    </label>
  )
  const number = (label, k, value, min, max, step = 1) => (
    <label>
      {label}
      <Entry
        type="number"
        step={step}
        min={min}
        max={max}
        name={k}
        value={draft[k] ?? value}
        field={field}
      />
    </label>
  )
  const colors = palette(draft)
  const customColors = Object.values(draft.theme_overrides || {}).filter(Boolean).length
  const override = (key, color = null) => field('theme_overrides', { [key]: color })
  function percent(label, k, steps, defaultValue) {
    const choice = draft[k] ?? defaultValue
    const selected = choice == null ? '' : (steps.find((x) => x >= choice) ?? steps.at(-1))
    return (
      <label>
        {label}
        <select
          name={k}
          value={selected}
          onChange={(e) => field(k, e.target.value ? Number(e.target.value) : null)}
        >
          {defaultValue == null && <option value="">Default</option>}
          {steps.map((x) => (
            <option value={x} key={x}>
              {defaultValue == null ? (x / 100).toFixed(1) : x + '%'}
            </option>
          ))}
        </select>
      </label>
    )
  }
  return (
    <div className="options">
      <div className="row opt-header">
        <div className="row opt-nav" aria-label="Preferences" role="group">
          {Object.entries(sections).map(([name, icon]) => (
            <button
              key={name}
              title={name}
              aria-pressed={name === section}
              className={name === section ? 'highlight' : ''}
              onClick={() => setSection(name)}
            >
              <Icon name={icon} />
              {name}
            </button>
          ))}
        </div>
        <button onClick={finish}>Close</button>
      </div>
      <div key={section} className={'opt-fields opt-' + section}>
        {section === 'General' && (
          <>
            <h4>Display</h4>
            {percent(
              'Global zoom (%)',
              'zoom_percent',
              zoomChoices(draft.font_size, draft.zoom_percent),
              100,
            )}
            <FontPicker family={draft.font_family} field={field} />
            {number('Font size (pt)', 'font_size', defaultPoints, 4, 96)}
            <label>
              Browser web view<span className="static-value">Chromium</span>
            </label>
            <BrowserProfile draft={draft} field={field} />
            <h4>Chat</h4>
            {percent('Text size', 'chat_text_percent', zoomSteps, 100)}
            {percent('Line height', 'chat_line_height_percent', [130, 140, 150, 160, 180], null)}
            <h4>Focus</h4>
            {flag('Automatic focus colors', 'focus_border_auto', autoFocusColor(draft))}
            <label>
              Focus border color
              <input
                type="color"
                name="focus_border_color"
                disabled={autoFocusColor(draft)}
                value={focusColor(draft)}
                onChange={(e) => field('focus_border_color', e.target.value)}
              />
            </label>
            <Opacity options={draft} field={field} />
            <h4>Session restoration</h4>
            {flag('Keep browser session data', 'persist_browser_session')}
            {flag('Resume kept agents if the terminal host is lost', 'auto_resume_agent_sessions')}
            <label title="Automatic cleanup is not available for current agents. Background agents keep running until you end them from Agents.">
              Background agent idle timeout (not active)
              <input
                disabled
                type="number"
                name="agent_idle_timeout_minutes"
                min={1}
                max={10080}
                value={Math.max(
                  1,
                  Math.min(
                    10080,
                    Number.isFinite(draft.agent_idle_timeout_minutes)
                      ? draft.agent_idle_timeout_minutes
                      : 30,
                  ),
                )}
              />
            </label>
            {flag('Restore terminal scrollback', 'restore_terminal_scrollback')}
            {window.flowmux.platform === 'linux' && <Isolation draft={draft} field={field} />}
            <h4>GTK migration</h4>
            <div className="row" style={{ flexWrap: 'wrap' }}>
              <button disabled={importing} onClick={() => gtkProfile('importGtk')}>
                Import GTK snapshot…
              </button>
              <button disabled={importing} onClick={() => gtkProfile('openGtkProfile')}>
                Open imported profile…
              </button>
            </div>
            <h4>Terminal</h4>
            {number('Terminal scrollback lines', 'scrollback_lines', 5000, 1000, 1000000)}
            {number(
              'Terminal mouse wheel speed (×)',
              'terminal_wheel_scroll_multiplier',
              1,
              0.5,
              5,
              0.25,
            )}
            {flag('Terminal minimap', 'terminal_minimap_enabled')}
            {number('Terminal minimap width (px)', 'terminal_minimap_width', 40, 12, 96)}
            {number('Terminal minimap opacity (%)', 'terminal_minimap_opacity', 50, 0, 100)}
            {window.flowmux.platform === 'win32' ? (
              <WindowsShell key={draft.default_shell} value={draft.default_shell} field={field} />
            ) : (
              <label>
                Default shell
                <Entry name="default_shell" placeholder="Login shell" value={draft.default_shell || ''} field={field} />
              </label>
            )}
            <h4>Notifications and activity</h4>
            {flag('System notifications', 'system_notifications_enabled')}
            {flag('Agents bar mode', 'agent_bar_mode', false)}
            <label>
              Highlight unread agents in
              <select
                name="agent_notification_target"
                value={
                  ['agent_bar', 'workspace', 'both'].includes(draft.agent_notification_target)
                    ? draft.agent_notification_target
                    : 'agent_bar'
                }
                onChange={(e) => field('agent_notification_target', e.target.value)}
              >
                <option value="agent_bar">Agents list</option>
                <option value="workspace">Workspace list</option>
                <option value="both">Both</option>
              </select>
            </label>
            {flag('AI Usage bar', 'usage_bar_enabled')}
            <h4>Editor and cursor</h4>
            {flag('Editor minimap', 'editor_minimap_enabled')}
            {flag('Cursor blink', 'cursor_blink')}
            {number('Cursor blink interval (ms)', 'cursor_blink_interval_ms', 530, 100, 2000, 10)}
            <h4>Experimental</h4>
            {flag('Allow All Agent Permission Request (Chat mode)', 'chat_auto_allow', false)}
            <p className="auto-warning">
              <strong>Warning</strong> — Checked agents can run commands and change or delete files
              without asking, including for requests already waiting in chat tabs. Questions, plans
              and requests for more sandbox access still wait for you. Use at your own risk.
            </p>
            {draft.chat_auto_allow === true && <AutoAllowAgents draft={draft} field={field} />}
            {flag('Auto-allow tool requests in Antigravity CLI (agy)', 'agy_cli_auto_allow', false)}
            <p className="auto-warning">
              <strong>Warning</strong> — Flowmux presses 1 for recognized one-time approvals in
              all local agy terminals, including pending requests. Commands and MCP tools can run
              and files can be read, changed or deleted without review. Use only where your
              organization permits automatic approval.
            </p>
          </>
        )}
        {section === 'Theme' && (
          <>
            <label>
              Theme
              <select
                name="theme"
                value={draft.theme || ''}
                onChange={(e) => field('theme', e.target.value || null)}
              >
                <option value="">
                  User theme file{draft.user_theme ? '' : ' (using Default)'}
                </option>
                <option value="default">Default</option>
                {Object.entries(themes).map(([key, t]) => (
                  <option key={key} value={key}>
                    {t.name}
                  </option>
                ))}
                <option value="dark">Desktop Dark</option>
                <option value="light">Desktop Light</option>
              </select>
            </label>
            <div
              className="color-preview"
              style={{ background: colors.background, color: colors.foreground }}
            >
              Flowmux
              <div>
                {'black red green yellow blue magenta cyan white brightBlack brightRed brightGreen brightYellow brightBlue brightMagenta brightCyan brightWhite'
                  .split(' ')
                  .map((key) => (
                    <span key={key} title={key} style={{ background: colors[key] }} />
                  ))}
              </div>
            </div>
            {[
              ['Background', 'background', colors.background],
              ['Foreground', 'foreground', colors.foreground],
              ['Cursor', 'cursor', colors.cursor],
              ['Selection background', 'selection_background', colors.selectionBackground],
              ['Selection foreground', 'selection_foreground', colors.selectionForeground],
              [
                'Chat background',
                'chat_background',
                draft.theme_overrides?.chat_background ||
                  (!draft.theme && draft.user_theme?.chat_background) ||
                  colors.background,
              ],
            ].map(([label, key, color]) => (
              <div key={key} className="key-row">
                <label>
                  {label}
                  <input
                    name={key}
                    type="color"
                    value={color || colors.foreground}
                    onChange={(e) => override(key, e.target.value)}
                  />
                </label>
                <button
                  type="button"
                  disabled={!draft.theme_overrides?.[key]}
                  onClick={() => override(key)}
                >
                  Reset
                </button>
              </div>
            ))}
            <small role="status">
              {customColors
                ? `Custom colors active: ${customColors}. Kept when switching themes.`
                : 'Using theme colors'}
            </small>
            <button
              type="button"
              disabled={!customColors}
              onClick={() => field('theme_overrides', {})}
            >
              Reset theme colors
            </button>
          </>
        )}
        {section === 'Keybindings' && <Keybindings options={draft} save={save} field={field} />}
        {['Update', 'Skills'].includes(section) && (
          <SystemSettings section={section} key={section} release={release} />
        )}
      </div>
      {error && (
        <p className="warning" role="alert">
          {error}
        </p>
      )}
      <div className="row option-buttons">
        {section === 'General' && (
          <button className="danger" title="Reset General preferences" onClick={reset}>
            Reset to defaults
          </button>
        )}
        <span className="grow" />
        <button onClick={() => setAbout(true)}>About</button>
      </div>
      {about && <About close={() => setAbout(false)} />}
    </div>
  )
}
