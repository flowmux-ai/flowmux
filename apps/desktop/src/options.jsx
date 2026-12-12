// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useState } from 'react'
import { themes, zoomSteps } from './themes'
const mac = window.flowmux.platform === 'darwin'
export const shortcuts = FLOWMUX_SHORTCUTS
function binding([id, , other, apple], options) {
  const custom = options.keybindings?.[id]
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
          {skills.map(({ name, targets }) => (
            <div className="skill" key={name}>
              <strong>{name === 'flowmux-browser' ? 'Flowmux CLI' : 'Flowmux Team'}</strong>
              <p>
                {name} · {targets.join(', ') || 'Not found in default skill folders'}
              </p>
            </div>
          ))}
          <p>
            Checks default user folders only. Manage installations and hooks with the native CLI.
          </p>
          <button type="button" disabled={busy} onClick={scan}>
            Refresh
          </button>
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
    <label>
      <input
        type="checkbox"
        checked={draft[k] ?? defaultValue}
        onChange={(e) => field(k, e.target.checked)}
      />
      {label}
    </label>
  )
  const number = (label, k, value, min, max) => (
    <label>
      {label}
      <input
        type="number"
        value={draft[k] ?? value}
        min={min}
        max={max}
        onChange={(e) => field(k, +e.target.value)}
      />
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
        {['General', 'Theme', 'Chat', 'Keybindings', 'Update', 'Skills'].map((name) => (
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
      <div className="opt-fields">
        {section === 'General' && (
          <>
            {number('Scrollback lines', 'scrollback_lines', 5000, 1000, 1000000)}
            {flag('Restore terminal scrollback', 'restore_terminal_scrollback')}
            {flag('Persist browser session', 'persist_browser_session')}
            {flag('System notifications', 'system_notifications_enabled')}
            {flag('Agents bar', 'agent_bar_mode', false)}
            {flag('Show AI usage', 'usage_bar_enabled')}
            {flag('Blink cursor', 'cursor_blink')}
            {flag('Editor minimap', 'editor_minimap_enabled')}
            {flag('Terminal minimap', 'terminal_minimap_enabled')}
            {number('Minimap width', 'terminal_minimap_width', 40, 12, 96)}
            {number('Minimap opacity (%)', 'terminal_minimap_opacity', 50, 0, 100)}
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
            <label>
              Font family
              <input
                value={draft.font_family || ''}
                placeholder="JetBrains Mono"
                onChange={(e) => field('font_family', e.target.value || null)}
              />
            </label>
            {number('Font size', 'font_size', 14, 8, 48)}
          </>
        )}
        {section === 'Chat' && (
          <>
            <label>
              Text size
              <select
                value={draft.chat_text_percent || 100}
                onChange={(e) => field('chat_text_percent', Number(e.target.value))}
              >
                {zoomSteps.map((n) => (
                  <option key={n} value={n}>
                    {n}%
                  </option>
                ))}
              </select>
            </label>
            {number('Line height (%)', 'chat_line_height_percent', 150, 100, 200)}
          </>
        )}
        {section === 'Keybindings' && (
          <>
            {shortcuts.map((row) => (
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
        {error && <p className="warning">{error}</p>}
      </div>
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
