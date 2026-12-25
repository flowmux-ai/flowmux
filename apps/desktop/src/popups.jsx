// SPDX-License-Identifier: GPL-3.0-or-later
import { composing } from '../accelerators.cjs'
import React, { useEffect, useLayoutEffect, useRef, useState } from 'react'

// Window-local palette history follows the GTK 20-entry policy.
let recent = []
function rank(row) {
  const index = recent.indexOf(row[0])
  return index === -1 ? 20 : index
}
// flowmux_core::WORKSPACE_PALETTE, plus the current custom colour.
const colors = [
  '#dc7b74',
  '#dc9a74',
  '#a5dc74',
  '#82dc74',
  '#74dc8e',
  '#74dcba',
  '#74d5dc',
  '#74b1dc',
  '#7489dc',
  '#8e74dc',
  '#c274dc',
  '#dc74c8',
  '#dc749a',
]
function TabColor({ value }) {
  const [hex, setHex] = useState(value)
  const options = [...new Set([value, ...colors])]
  return (
    <div className="tab-color">
      <div className="swatches">
        {options.map((c) => (
          <button
            type="button"
            key={c}
            aria-pressed={hex.toLowerCase() === c}
            aria-label={c}
            style={{ backgroundColor: c }}
            onClick={() => setHex(c)}
          >
            {hex.toLowerCase() === c ? '✓' : ''}
          </button>
        ))}
      </div>
      <div className="row">
        <span style={{ backgroundColor: /^#[0-9a-f]{6}$/i.test(hex) ? hex : value }} />
        <input
          name="field"
          type="text"
          value={hex}
          aria-label="Workspace color"
          onChange={(e) => setHex(e.target.value)}
          pattern="#[a-fA-F0-9]{6}"
          maxLength={7}
          required
        />
      </div>
    </div>
  )
}
export function Popup({ model, close, onCancel, children }) {
  const ref = useRef(null),
    list = useRef(null)
  const [sub, setSub] = useState(null)
  const [saving, setSaving] = useState(false)
  const [saveError, setSaveError] = useState('')
  const [initialPointer, setInitialPointer] = useState(model.fromPointer)
  const [query, setQuery] = useState(''),
    [index, setIndex] = useState(0)
  const [files, setFiles] = useState(null)
  useEffect(() => {
    if (!model.quickOpen) return
    let active = true
    model.quickOpen().then(
      (items) => {
        if (active) setFiles(items)
      },
      (error) => {
        if (active) {
          setFiles([])
          setSaveError('Quick Open unavailable: ' + error.message)
        }
      },
    )
    return () => {
      active = false
    }
  }, [model.quickOpen])
  const rows = React.useMemo(
    () =>
      sub
        ? [['Back', () => {}], ...sub.items]
        : (model.kind === 'palette'
            ? [...model.items, ...(files || [])].sort((a, b) => rank(a) - rank(b))
            : model.items || []
          ).filter(([name, , , action]) => {
            const text = (model.kind === 'palette' && action ? name + ' ' + action : name).toLowerCase()
            // Words can be given in any order.
            return query.toLowerCase().split(/\s+/).every((word) => {
              let at = -1
              return [...word].every((ch) => (at = text.indexOf(ch, at + 1)) >= 0)
            })
          }),
    [model, query, sub, files],
  )
  const selected = rows[index]?.[1] ? index : rows.findIndex((row) => row[1])
  const menu = model.kind === 'menu'
  const chatSettings = model.surface === 'chat-settings' && !sub
  const anchored = menu || ['notifications', 'bookmarks', 'downloads'].includes(model.kind)
  const palette = model.kind === 'palette'
  const back = () => {
    setIndex(sub.index)
    setSub(null)
  }
  const choose = (i) => {
    if (sub && i === 0) return back()
    const fn = rows[i]?.[1]
    if (Array.isArray(fn)) {
      setSub({ items: fn, index: i })
      setIndex(0)
    } else {
      if (fn && palette) {
        const label = rows[i][0]
        recent = [label, ...recent.filter((x) => x !== label)].slice(0, 20)
      }
      run(fn)
    }
  }
  const dismiss = () => {
    if (saving) return
    model.pending?.finish('Close cancelled')
    onCancel()
  }
  const run = (fn) => {
    if (fn) {
      close()
      fn()
    }
  }
  // Updating a live close warning must not steal focus from the selected button.
  const dialogIdentity = model.closeTabs || model
  useLayoutEffect(() => {
    const d = ref.current
    d.showModal()
    const first = model.primary
      ? d.querySelector('button[type=submit]')
      : d.querySelector('input:not([popover] input),.handoff select,[data-default]') ||
        d.querySelector('button:not(:disabled)')
    first?.focus()
    if (first?.type === 'text') first.select()
    return () => d.close()
  }, [dialogIdentity])
  useLayoutEffect(() => {
    if (!anchored) return
    const d = ref.current
    const window = d.ownerDocument.defaultView
    const position = () => {
      const { innerWidth, innerHeight } = window
      if (model.surface === 'chat-settings')
        d.style.maxHeight = Math.max(model.above, innerHeight - model.y) - 8 + 'px'
      const x = Math.min(model.x, innerWidth - d.offsetWidth - 6)
      let y = model.y
      if (y + d.offsetHeight > innerHeight && model.above >= d.offsetHeight)
        y = model.above - d.offsetHeight
      d.style.left = Math.max(5, x) + 'px'
      d.style.top = Math.max(5, Math.min(y, innerHeight - d.offsetHeight - 6)) + 'px'
    }
    position()
    // GTK defers deactivation until the event loop is idle. A transient
    // focus transfer inside the same window must not dismiss the menu.
    let deactivateTimer
    const focus = () => window.clearTimeout(deactivateTimer)
    const blur = () => {
      focus()
      deactivateTimer = window.setTimeout(close, 0)
    }
    if (menu) {
      window.addEventListener('blur', blur)
      window.addEventListener('focus', focus)
    }
    const observer = new window.ResizeObserver(position)
    observer.observe(d)
    window.addEventListener('resize', position)
    return () => {
      focus()
      window.removeEventListener('blur', blur)
      window.removeEventListener('focus', focus)
      observer.disconnect()
      window.removeEventListener('resize', position)
    }
  }, [model])
  const focusItem = (i) => list.current?.querySelectorAll('[role^=menuitem]')[i]?.focus()
  useLayoutEffect(() => {
    if (!menu) return
    if (chatSettings) {
      const checked = list.current.querySelectorAll('[aria-checked=true]')
      for (const row of checked)
        row.scrollIntoView({ block: 'center', container: 'nearest' })
      if (checked.length) return checked[0].focus({ preventScroll: true })
    }
    focusItem(selected)
  }, [sub, model])
  useEffect(() => {
    if (palette) list.current?.children[selected]?.scrollIntoView({ block: 'nearest' })
  }, [selected])
  // Arrows move between a dialog's buttons, like Tab but without leaving them.
  function moveButton(e) {
    const step = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -1, ArrowDown: 1 }[e.key]
    const actions = e.target.closest('.actions')
    if (!step || !actions || e.ctrlKey || e.altKey || e.metaKey || e.shiftKey) return
    if (/Up|Down/.test(e.key) && !actions.classList.contains('stacked')) return
    e.preventDefault()
    const buttons = [...actions.querySelectorAll('button:not(:disabled)')]
    buttons[buttons.indexOf(e.target) + step]?.focus()
  }
  function keys(e) {
    moveButton(e)
    if (composing(e) || !rows.length || !(palette || menu)) return
    if (initialPointer) setInitialPointer(false)
    if (menu && e.key === 'ArrowRight' && Array.isArray(rows[selected]?.[1])) {
      e.preventDefault()
      choose(selected)
      return
    }
    if (sub && ['Escape', 'ArrowLeft'].includes(e.key)) {
      e.preventDefault()
      back()
      return
    }
    if (e.key === 'Enter' && palette) {
      e.preventDefault()
      choose(selected)
      return
    }
    if (!['ArrowUp', 'ArrowDown', 'Home', 'End'].includes(e.key)) return
    e.preventDefault()
    let next = selected
    for (let j = 0; j < rows.length; j++) {
      if (j === 0 && e.key === 'Home') next = 0
      else if (j === 0 && e.key === 'End') next = rows.length - 1
      else next = (next + (['ArrowUp', 'End'].includes(e.key) ? -1 : 1) + rows.length) % rows.length
      if (rows[next][1]) break
    }
    setIndex(next)
    if (menu) focusItem(next)
  }
  const item = ([name, fn, key, title, group, checked], i) => (
    <button
      key={i}
      title={title || undefined}
      role={group ? 'menuitemradio' : menu ? 'menuitem' : undefined}
      aria-checked={checked}
      aria-label={group ? group + ' · ' + name : undefined}
      aria-haspopup={Array.isArray(fn) ? 'menu' : undefined}
      data-separator={key === 'separator' || undefined}
      onPointerMove={(e) => {
        if (initialPointer) setInitialPointer(false)
        if (menu && e.currentTarget.ownerDocument.activeElement !== e.currentTarget)
          e.currentTarget.focus({ preventScroll: true })
      }}
      disabled={!fn}
      onFocus={() => setIndex(i)}
      className={selected === i && (palette || (menu && !initialPointer)) ? 'highlight' : ''}
      onClick={() => choose(i)}
    >
      {name}
      {key && key !== 'separator' && <small>{key}</small>}
    </button>
  )
  function chatItems() {
    // Keep the flat indices for keyboard navigation across lists and actions.
    const groups = Map.groupBy(rows.map(item), (_, i) => rows[i][4])
    return Array.from(groups, ([group, buttons]) =>
      group ? (
        <div key={group} role="group" aria-label={group}>
          <div className="menu-group" aria-hidden="true">{group}</div>
          <div className="chat-choices">{buttons}</div>
        </div>
      ) : buttons,
    )
  }
  return (
    <dialog
      ref={ref}
      aria-label={
        model.title ||
        (model.kind === 'downloads'
          ? 'Downloads'
          : model.kind === 'bookmarks'
            ? 'Bookmarks'
            : model.kind === 'notifications'
              ? 'Notifications'
              : 'Menu')
      }
      aria-describedby={
        model.kind === 'page-dialog' && model.body ? 'page-dialog-message' : undefined
      }
      className={model.kind}
      style={model.fontSize ? { fontSize: model.fontSize } : undefined}
      data-surface-menu={menu ? model.surface : undefined}
      data-pointer-open={initialPointer || undefined}
      onCancel={(e) => {
        e.preventDefault()
        if (sub) back()
        else dismiss()
      }}
      onKeyDown={keys}
      onPointerDown={(e) => {
        if (e.target === ref.current) {
          const r = ref.current.getBoundingClientRect()
          if (
            e.clientX < r.left ||
            e.clientX > r.right ||
            e.clientY < r.top ||
            e.clientY > r.bottom
          )
            dismiss()
        }
      }}
    >
      {model.title && model.kind !== 'office' && <h2>{model.title}</h2>}
      {model.body && (
        <p
          id={model.kind === 'page-dialog' ? 'page-dialog-message' : undefined}
          style={
            model.primary && model.kind !== 'page-dialog'
              ? { whiteSpace: 'pre-line', textAlign: 'left' }
              : undefined
          }
        >
          {model.body}
        </p>
      )}
      {palette && (
        <input
          type="text"
          aria-label="Search commands"
          placeholder="Search commands…"
          value={query}
          onChange={(e) => {
            setIndex(0)
            setQuery(e.target.value)
          }}
        />
      )}
      {children ??
        (model.kind === 'ssh' ? (
          <SshForm cancel={dismiss} connect={(params) => run(() => model.accept(params))} />
        ) : model.items ? (
          <div className="choices" ref={list} role={menu ? 'menu' : undefined}>
            {sub ? (
              <>
                {item(rows[0], 0)}
                <div className="menu-destinations" role="none">
                  {sub.items.map((row, i) => item(row, i + 1))}
                </div>
              </>
            ) : chatSettings ? chatItems() : rows.map(item)}
            {!rows.length && (
              <p>{model.quickOpen && !files ? 'Finding files…' : 'No matching commands'}</p>
            )}
            {palette && saveError && <p role="alert">{saveError}</p>}
          </div>
        ) : (
          <form
            onSubmit={async (e) => {
              e.preventDefault()
              if (model.destructive && e.nativeEvent.submitter?.value !== 'commit') return dismiss()
              const field = e.currentTarget.elements.field
              const value = field?.value
              if (model.save) {
                if (saving) return
                setSaving(true)
                try {
                  await model.save(value)
                  if (field.isConnected) close()
                } catch (err) {
                  setSaveError(err.message)
                  setSaving(false)
                  field.focus()
                }
                return
              }
              run(() => model.accept(value))
            }}
          >
            {model.fieldLabel && <label htmlFor="edit-name">{model.fieldLabel}</label>}
            {model.kind === 'color' ? (
              <TabColor value={model.value} />
            ) : (
              model.value !== undefined && (
                <input
                  id={model.fieldLabel ? 'edit-name' : undefined}
                  readOnly={saving}
                  aria-invalid={saveError ? true : undefined}
                  aria-label={
                    model.kind === 'page-dialog'
                      ? model.body || model.title
                      : model.fieldLabel || model.title
                  }
                  type="text"
                  name="field"
                  maxLength={model.kind === 'page-dialog' ? 65536 : 160}
                  defaultValue={model.value}
                />
              )
            )}
            {saveError && (
              <p className="warning" aria-live="polite">
                {saveError}
              </p>
            )}
            <div className={model.alternative ? 'actions stacked' : 'actions'}>
              {!model.alert && (
                <button type="button" disabled={saving} onClick={dismiss}>
                  {model.cancelLabel || 'Cancel'}
                </button>
              )}
              {model.discard && (
                <button type="button" className="danger" onClick={() => run(model.discard)}>
                  Discard
                </button>
              )}
              <button
                type="submit"
                disabled={saving}
                value="commit"
                className={model.destructive ? 'danger' : 'ok'}
              >
                {model.action || 'OK'}
              </button>
              {model.alternative && (
                <button type="button" className="danger" onClick={() => run(model.alternative.run)}>
                  {model.alternative.label}
                </button>
              )}
              {model.keep && (
                <button type="button" className="ok keep" onClick={() => run(model.keep)}>
                  Keep running
                </button>
              )}
            </div>
          </form>
        ))}
    </dialog>
  )
}

function SshForm({ cancel, connect }) {
  const [error, setError] = useState('')
  const form = useRef(null),
    edited = useRef(false)
  const [status, setStatus] = useState('Loading last successful connection…')
  useEffect(() => {
    let live = true
    window.flowmux
      .service({ op: 'sshHistory' })
      .then((saved) => {
        if (!live) return
        if (!saved || edited.current) {
          setStatus('Successful connections are remembered in your system keyring.')
          return
        }
        for (const key of ['host', 'cwd', 'name', 'port', 'identity_file', 'config_file'])
          form.current.elements.namedItem(key).value =
            (key === 'name' ? saved.name : saved.ssh[key]) ?? ''
        form.current.elements.namedItem('tmux').checked = !!saved.ssh.tmux
        setStatus('Last successful connection loaded from system keyring.')
      })
      .catch(() => {
        if (live)
          setStatus('SSH history unavailable. Unlock or enable your system keyring and try again.')
      })
    return () => {
      live = false
    }
  }, [])
  function submit(event) {
    event.preventDefault()
    const fields = event.currentTarget.elements
    const value = (key) => fields.namedItem(key).value.trim() || undefined
    const host = value('host'),
      cwd = value('cwd'),
      port = value('port')
    function invalid(key, message) {
      fields.namedItem(key).focus()
      setError(message)
    }
    if (!host || !/^(?:(?!-)[\w.-]+@)?(?!-)(?:[\w.:%-]+|\[[\w.:%-]+\])$/.test(host))
      return invalid('host', 'Enter a host alias or user@hostname.')
    if (cwd && !cwd.startsWith('/'))
      return invalid('cwd', 'Enter an absolute remote directory starting with /.')
    if (port && (!/^\d+$/.test(port) || +port < 1 || +port > 65535))
      return invalid('port', 'SSH port must be between 1 and 65535.')
    connect({
      name: value('name'),
      ssh: {
        host,
        cwd,
        port: port ? +port : undefined,
        identity_file: value('identity_file'),
        config_file: value('config_file'),
        tmux: fields.namedItem('tmux').checked,
      },
    })
  }
  return (
    <form
      ref={form}
      onInput={() => {
        edited.current = true
      }}
      onSubmit={submit}
    >
      <div className="ssh-fields">
        {[
          ['host', 'Host', 'Host alias or user@hostname'],
          ['cwd', 'Remote directory', '/srv/project (optional)'],
          ['name', 'Workspace name', 'Optional'],
          ['port', 'Port', 'From SSH config (default 22)'],
          ['identity_file', 'Identity file', 'Optional local key path'],
          ['config_file', 'SSH config file', 'Optional; defaults to ~/.ssh/config'],
        ].map(([key, label, hint]) => (
          <label key={key}>
            {label}
            <input
              name={key}
              type="text"
              autoComplete="off"
              spellCheck={false}
              placeholder={hint}
              inputMode={key === 'port' ? 'numeric' : undefined}
              maxLength={key === 'host' || key === 'name' ? 255 : 4096}
            />
          </label>
        ))}
        <label className="row">
          <input name="tmux" type="checkbox" />
          Keep remote sessions with tmux
        </label>
        <small>
          Authentication and host key confirmation use OpenSSH.
          <br />
          Remote host requires a POSIX-compatible login shell.
          <br />
          <span role="status">{status}</span>
        </small>
        {error && <div role="alert">{error}</div>}
      </div>
      <div className="actions">
        <button type="button" onClick={cancel}>
          Cancel
        </button>
        <button type="submit" className="ok">
          Connect
        </button>
      </div>
    </form>
  )
}
