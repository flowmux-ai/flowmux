// SPDX-License-Identifier: GPL-3.0-or-later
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
          aria-label="Tab Color"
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
  const [query, setQuery] = useState(''),
    [index, setIndex] = useState(0)
  const rows = React.useMemo(
    () =>
      sub
        ? [['Back', () => {}], ...sub.items]
        : (model.kind === 'palette'
            ? [...model.items].sort((a, b) => rank(a) - rank(b))
            : model.items || []
          ).filter(([name]) => {
            let rest = name.toLowerCase()
            for (const ch of query.toLowerCase().replaceAll(' ', '')) {
              const i = rest.indexOf(ch)
              if (i < 0) return false
              rest = rest.slice(i + 1)
            }
            return true
          }),
    [model, query, sub],
  )
  const selected = rows[index]?.[1] ? index : rows.findIndex((row) => row[1])
  const menu = model.kind === 'menu'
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
    model.pending?.finish('Close cancelled')
    onCancel()
  }
  const run = (fn) => {
    if (fn) {
      close()
      fn()
    }
  }
  useLayoutEffect(() => {
    const d = ref.current
    d.showModal()
    const first = model.primary
      ? d.querySelector('button[type=submit]')
      : d.querySelector('input') || d.querySelector('button:not(:disabled)')
    first?.focus()
    if (first?.type === 'text') first.select()
    return () => d.close()
  }, [model])
  useLayoutEffect(() => {
    if (!anchored) return
    const d = ref.current
    const window = d.ownerDocument.defaultView
    const position = () => {
      const { innerWidth, innerHeight } = window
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
    const observer = new ResizeObserver(position)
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
  useLayoutEffect(() => {
    if (menu) list.current?.children[selected]?.focus()
  }, [sub])
  useEffect(() => {
    list.current?.children[selected]?.scrollIntoView({ block: 'nearest' })
  }, [selected])
  function keys(e) {
    if (e.isComposing || !rows.length || !(palette || menu)) return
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
    if (menu) list.current.children[next]?.focus()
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
          placeholder={model.placeholder || 'Search commands…'}
          value={query}
          onChange={(e) => {
            setIndex(0)
            setQuery(e.target.value)
          }}
        />
      )}
      {children ??
        (model.items ? (
          <div className="choices" ref={list} role={menu ? 'menu' : undefined}>
            {rows.map(([name, fn, key], i) => (
              <button
                key={i}
                role={menu ? 'menuitem' : undefined}
                aria-haspopup={Array.isArray(fn) ? 'menu' : undefined}
                data-separator={key === 'separator' || undefined}
                onPointerMove={(e) => {
                  if (menu && e.currentTarget.ownerDocument.activeElement !== e.currentTarget)
                    e.currentTarget.focus({ preventScroll: true })
                }}
                disabled={!fn}
                onFocus={() => setIndex(i)}
                className={selected === i && palette ? 'highlight' : ''}
                onClick={() => choose(i)}
              >
                {name}
                {key && key !== 'separator' && <small>{key}</small>}
              </button>
            ))}
            {!rows.length && <p>No matching commands</p>}
          </div>
        ) : (
          <form
            onSubmit={(e) => {
              e.preventDefault()
              if (model.destructive && e.nativeEvent.submitter?.value !== 'commit') return dismiss()
              const value = e.currentTarget.elements.field?.value
              run(() => model.accept(value))
            }}
          >
            {model.kind === 'color' ? (
              <TabColor value={model.value} />
            ) : (
              model.value !== undefined && (
                <input
                  aria-label={
                    model.kind === 'page-dialog' ? model.body || model.title : model.title
                  }
                  type="text"
                  name="field"
                  maxLength={model.kind === 'page-dialog' ? 65536 : 160}
                  defaultValue={model.value}
                />
              )
            )}
            <div className="actions">
              {!model.alert && (
                <button type="button" onClick={dismiss}>
                  Cancel
                </button>
              )}
              {model.discard && (
                <button type="button" className="danger" onClick={() => run(model.discard)}>
                  Discard
                </button>
              )}
              <button type="submit" value="commit" className={model.destructive ? 'danger' : 'ok'}>
                {model.action || 'OK'}
              </button>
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
