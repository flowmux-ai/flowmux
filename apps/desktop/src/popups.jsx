// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useLayoutEffect, useRef, useState } from 'react'

export function Popup({ model, close }) {
  const ref = useRef(null),
    list = useRef(null)
  const [query, setQuery] = useState(''),
    [index, setIndex] = useState(0)
  const rows = React.useMemo(
    () =>
      model.search
        ? model.search(query)
        : (model.items || []).filter(([name]) => {
            let rest = name.toLowerCase()
            for (const ch of query.toLowerCase().replaceAll(' ', '')) {
              const i = rest.indexOf(ch)
              if (i < 0) return false
              rest = rest.slice(i + 1)
            }
            return true
          }),
    [model, query],
  )
  const selected = rows[index]?.[1] ? index : rows.findIndex((row) => row[1])
  const menu = model.kind === 'menu'
  const palette = model.kind === 'palette'
  const run = (fn) => {
    if (fn) {
      close()
      fn()
    }
  }
  useLayoutEffect(() => {
    const d = ref.current
    d.showModal()
    if (menu) {
      d.style.left = Math.max(5, Math.min(model.x, innerWidth - d.offsetWidth - 6)) + 'px'
      d.style.top = Math.max(5, Math.min(model.y, innerHeight - d.offsetHeight - 6)) + 'px'
    }
    const first = d.querySelector('input') || d.querySelector('button:not(:disabled)')
    first?.focus()
    if (first?.type === 'text') first.select()
    return () => d.close()
  }, [model])
  useEffect(() => {
    list.current?.children[index]?.scrollIntoView({ block: 'nearest' })
  }, [index])
  function keys(e) {
    if (e.isComposing || !rows.length || !(palette || menu)) return
    if (e.key === 'Enter' && palette) {
      e.preventDefault()
      run(rows[selected]?.[1])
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
      aria-label={model.title || 'Menu'}
      className={model.kind}
      onCancel={(e) => {
        e.preventDefault()
        close()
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
            close()
        }
      }}
    >
      {model.title && <h2>{model.title}</h2>}
      {model.body && <p>{model.body}</p>}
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
      {model.items || model.search ? (
        <div className="choices" ref={list} role={menu ? 'menu' : undefined}>
          {rows.map(([name, fn, key], i) => (
            <button
              key={i}
              role={menu ? 'menuitem' : undefined}
              disabled={!fn}
              onFocus={() => setIndex(i)}
              className={selected === i && palette ? 'highlight' : ''}
              onClick={() => run(fn)}
            >
              {name}
              <small>{key}</small>
            </button>
          ))}
          {!rows.length && <p>No matching commands</p>}
        </div>
      ) : (
        <form
          onSubmit={(e) => {
            e.preventDefault()
            if (model.destructive && e.nativeEvent.submitter?.value !== 'commit') return close()
            const value = e.currentTarget.elements.field?.value
            run(() => model.accept(value))
          }}
        >
          {model.value !== undefined && (
            <input
              aria-label={model.title}
              type={model.kind === 'color' ? 'color' : 'text'}
              name="field"
              maxLength={160}
              defaultValue={model.value}
            />
          )}
          <div className="actions">
            <button type="button" onClick={close}>
              Cancel
            </button>
            <button type="submit" value="commit" className={model.destructive ? 'danger' : 'ok'}>
              {model.action || 'OK'}
            </button>
          </div>
        </form>
      )}
    </dialog>
  )
}
