// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState } from 'react'
import { autoFocusColor, focusColor, palette, themes, zoomSteps } from './themes'
const mac = window.flowmux.platform === 'darwin'
export const shortcuts = FLOWMUX_SHORTCUTS
export const KeyHints = React.createContext({})
const editable = (id) => id !== 'copy' && id !== 'paste'
function binding([id, , other, apple], options) {
  const custom = editable(id) && options.keybindings?.[id]
  return Array.isArray(custom) ? custom : [mac ? apple : other]
}
function normalize(value) {
  const text = String(value)
    .toLowerCase()
    .replaceAll('<primary>', '<ctrl>')
    .replaceAll('<control>', '<ctrl>')
  return (
    ['ctrl', 'alt', 'shift', 'meta'].filter((x) => text.includes('<' + x + '>')).join('+') +
    ':' +
    text.replace(/<[^>]+>|_|arrow/g, '')
  )
}
const keyNames = {
  ctrl: 'Ctrl',
  alt: 'Alt',
  shift: 'Shift',
  meta: mac ? 'Cmd' : 'Meta',
  pageup: 'Page Up',
  pagedown: 'Page Down',
}
const pretty = (key) => keyNames[key] || key[0].toUpperCase() + key.slice(1)
export function hints(opt) {
  const result = {}
  for (const row of shortcuts) {
    const [id] = row
    const keys = binding(row, opt).map(normalize)
    result[id] = keys
      .map((chord) => {
        const split = chord.indexOf(':')
        const key = chord.slice(split + 1)
        if (!key) return ''
        return [...chord.slice(0, split).split('+'), key].filter(Boolean).map(pretty).join('+')
      })
      .filter(Boolean)
      .join(', ')
  }
  return result
}
let previous, accelerators
export function shortcut(e, opt) {
  const chord =
    [e.ctrlKey && 'ctrl', e.altKey && 'alt', e.shiftKey && 'shift', e.metaKey && 'meta']
      .filter(Boolean)
      .join('+') +
    ':' +
    e.key.toLowerCase().replace('arrow', '')
  if (!e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey && e.key.length === 1) return
  if (previous !== opt) {
    previous = opt
    accelerators = new Map()
    for (const row of shortcuts)
      for (const value of binding(row, opt)) {
        const key = normalize(value)
        if (!accelerators.has(key)) accelerators.set(key, row[0])
      }
  }
  return accelerators.get(chord)
}
function Keybinding({ row, draft, field }) {
  const [id, name] = row
  const [recording, record] = useState(false)
  function change(value) {
    const bindings = { ...draft.keybindings }
    if (value === undefined) delete bindings[id]
    else bindings[id] = value
    field('keybindings', bindings)
  }
  function capture(e) {
    if (!recording) return
    e.preventDefault()
    e.stopPropagation()
    if (e.key === 'Escape') {
      record(false)
      return
    }
    if (
      e.isComposing ||
      e.repeat ||
      ['Control', 'Shift', 'Alt', 'Meta', 'Dead', 'Process', 'Unidentified', ',', ' '].includes(
        e.key,
      )
    )
      return
    if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) return
    const key =
      e.key.length === 1
        ? e.key.toLowerCase()
        : e.key.replace(/^Arrow/, '').replace(/^Page/, 'Page_')
    change([
      (e.ctrlKey ? '<Ctrl>' : '') +
        (e.altKey ? '<Alt>' : '') +
        (e.shiftKey ? '<Shift>' : '') +
        (e.metaKey ? '<Meta>' : '') +
        key,
    ])
    record(false)
  }
  return (
    <div className="key-row" data-action={id}>
      <label>
        {name}
        <input
          aria-label={name}
          placeholder="Unbound"
          value={binding(row, draft).join(', ')}
          onChange={(e) => change(e.target.value.split(',').map((x) => x.trimStart()))}
          onBlur={(e) => {
            if (Object.hasOwn(draft.keybindings || {}, id))
              change(
                e.target.value
                  .split(',')
                  .map((x) => x.trim())
                  .filter(Boolean),
              )
          }}
        />
      </label>
      <button
        type="button"
        onClick={(e) => {
          e.currentTarget.focus()
          record(!recording)
        }}
        onKeyDown={capture}
        onBlur={() => record(false)}
      >
        {recording ? 'Press keys…' : 'Capture'}
      </button>
      <button
        type="button"
        disabled={!Object.hasOwn(draft.keybindings || {}, id)}
        onClick={() => change()}
      >
        Reset
      </button>
    </div>
  )
}
function SystemSettings({ section }) {
  const [version, setVersion] = useState(''),
    [latest, setLatest] = useState(''),
    [skills, setSkills] = useState([]),
    [team, setTeam] = useState({}),
    [notice, setNotice] = useState(''),
    [error, fail] = useState(''),
    [busy, check] = useState(false)
  async function query(op, update) {
    fail('')
    check(true)
    try {
      const result = await window.flowmux.service({ op })
      update?.(result)
    } catch (e) {
      fail(e.message)
    } finally {
      check(false)
    }
  }
  const scan = () => query('skills', setSkills)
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
    else query('version', setVersion)
  }, [section])
  return (
    <>
      {section === 'Update' ? (
        <>
          <p>Flowmux · Desktop preview {version}</p>
          <p>This build runs from source. Release checks are manual.</p>
          {latest && <p>Latest Flowmux release · {latest}</p>}
          <div className="row">
            <button type="button" disabled={busy} onClick={() => query('latest', setLatest)}>
              Check for updates
            </button>
            <button type="button" onClick={() => query('releases')}>
              View releases
            </button>
          </div>
        </>
      ) : (
        <>
          <p>
            Choose a skill, then install it for the agents you use. Updates and removal preserve
            modified files in backups.
          </p>
          {skills.map(({ name, rows, preview }) => (
            <div className="skill" key={name} data-skill={name}>
              <strong>{name === 'flowmux-browser' ? 'Flowmux CLI' : 'Flowmux Team'}</strong>
              <details>
                <summary>View skill instructions</summary>
                <pre>{preview}</pre>
              </details>
              {rows.map(({ agent, status, dir, installed, error }) => (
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
export function Options({ options, close }) {
  const [section, setSection] = useState('General'),
    [draft, set] = useState(options),
    [error, fail] = useState('')
  const field = (k, v) => set((d) => ({ ...d, [k]: v }))
  const flag = (label, k, defaultValue = true) => (
    <label className="option-toggle">
      <input
        type="checkbox"
        checked={draft[k] ?? defaultValue}
        onChange={(e) => field(k, e.target.checked)}
      />
      {label}
    </label>
  )
  const number = (label, k, value, min, max, step = 1) => (
    <label>
      {label}
      <input
        type="number"
        step={step}
        name={k}
        value={draft[k] ?? value}
        min={min}
        max={max}
        onChange={(e) => field(k, +e.target.value)}
      />
    </label>
  )
  const colors = palette(draft)
  function override(key, color) {
    const next = { ...draft.theme_overrides }
    if (color) next[key] = color
    else delete next[key]
    field('theme_overrides', next)
  }
  const percent = (label, k, steps, value) => (
    <label>
      {label}
      <select name={k} value={draft[k] || value} onChange={(e) => field(k, Number(e.target.value))}>
        {steps.map((step) => (
          <option key={step} value={step}>
            {step}%
          </option>
        ))}
      </select>
    </label>
  )
  return (
    <form
      onSubmit={async (e) => {
        e.preventDefault()
        try {
          await window.flowmux.service({ op: 'options', options: draft })
          close()
        } catch (e) {
          fail(e.message)
        }
      }}
    >
      <div className="row opt-nav">
        {['General', 'Theme', 'Keybindings', 'Update', 'Skills'].map((name) => (
          <button
            type="button"
            key={name}
            className={name === section ? 'highlight' : ''}
            onClick={() => setSection(name)}
          >
            {name}
          </button>
        ))}
      </div>
      <div key={section} className="opt-fields">
        {section === 'General' && (
          <>
            <h4>Display</h4>
            {number('Global zoom (%)', 'zoom_percent', 100, 50, 200)}
            <label>
              Terminal font
              <input
                value={draft.font_family || ''}
                placeholder="JetBrains Mono"
                onChange={(e) => field('font_family', e.target.value || null)}
              />
            </label>
            {number('Font size (pt)', 'font_size', 14, 8, 48)}
            <label>
              Browser web view<span>Chromium</span>
            </label>
            <h4>Chat</h4>
            {percent('Text size', 'chat_text_percent', zoomSteps, 100)}
            {percent('Line height', 'chat_line_height_percent', [130, 140, 150, 160, 180], 150)}
            <h4>Focus</h4>
            {flag('Automatic focus colors', 'focus_border_auto', autoFocusColor(draft))}
            <label>
              Focus border color
              <input
                type="color"
                disabled={autoFocusColor(draft)}
                value={focusColor(draft)}
                onChange={(e) => field('focus_border_color', e.target.value)}
              />
            </label>
            {number('Focus border opacity (%)', 'focus_border_opacity', 30, 0, 100)}
            <h4>Session restoration</h4>
            {flag('Keep browser session data', 'persist_browser_session')}
            {flag('Restore terminal scrollback', 'restore_terminal_scrollback')}
            <h4>Terminal</h4>
            {number('Terminal scrollback lines', 'scrollback_lines', 5000, 1000, 1000000)}
            {number(
              'Terminal mouse wheel speed (×)',
              'terminal_wheel_scroll_multiplier',
              1,
              0.5,
              5,
              0.5,
            )}
            {flag('Terminal minimap', 'terminal_minimap_enabled')}
            {number('Terminal minimap width (px)', 'terminal_minimap_width', 40, 12, 96)}
            {number('Terminal minimap opacity (%)', 'terminal_minimap_opacity', 50, 0, 100)}
            <label>
              Default shell
              <input
                name="default_shell"
                placeholder={window.flowmux.platform === 'win32' ? 'PowerShell' : 'Login shell'}
                value={draft.default_shell || ''}
                onChange={(e) => field('default_shell', e.target.value || null)}
              />
            </label>
            <h4>Notifications and activity</h4>
            {flag('System notifications', 'system_notifications_enabled')}
            {flag('Agents bar mode', 'agent_bar_mode', false)}
            {flag('AI Usage bar', 'usage_bar_enabled')}
            <h4>Editor and cursor</h4>
            {flag('Editor minimap', 'editor_minimap_enabled')}
            {flag('Cursor blink', 'cursor_blink')}
          </>
        )}
        {section === 'Theme' && (
          <>
            <label>
              Theme
              <select
                value={draft.theme || 'dark'}
                onChange={(e) => field('theme', e.target.value)}
              >
                <option value="dark">Dark</option>
                <option value="light">Light</option>
                <option value="default">Default</option>
                {Object.entries(themes).map(([key, t]) => (
                  <option key={key} value={key}>
                    {t.name}
                  </option>
                ))}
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
                draft.theme_overrides?.chat_background || colors.background,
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
            <button type="button" onClick={() => field('theme_overrides', {})}>
              Reset to defaults
            </button>
          </>
        )}
        {section === 'Keybindings' && (
          <>
            {shortcuts
              .filter(([id]) => editable(id))
              .map((row) => (
                <Keybinding key={row[0]} row={row} draft={draft} field={field} />
              ))}
            <button type="button" onClick={() => field('keybindings', {})}>
              Reset to defaults
            </button>
          </>
        )}
        {['Update', 'Skills'].includes(section) && (
          <SystemSettings section={section} key={section} />
        )}
      </div>
      {error && (
        <p className="warning" role="alert">
          {error}
        </p>
      )}
      <div className="actions">
        <button type="button" onClick={close}>
          Cancel
        </button>
        <button className="ok" type="submit">
          Apply
        </button>
      </div>
    </form>
  )
}
