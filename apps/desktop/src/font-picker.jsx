// SPDX-License-Identifier: GPL-3.0-or-later
import { composing } from '../accelerators.cjs'
import React, { useId, useRef, useState } from 'react'
import { fontChoices } from '../display.cjs'
import { Icon } from './icons'

const defaultLabel = 'System default (JetBrains Mono)'

// Only enumerate after opening the picker. Keep the filtered names in this
// dialog, never the font data or a system-wide list in the profile.
async function installedFamilies() {
  let candidates = FLOWMUX_FONTS
  try {
    const faces = await window.queryLocalFonts()
    if (faces.length)
      candidates = fontChoices(new Set(faces.map((face) => face.family)), FLOWMUX_FONTS)
  } catch {
    // When enumeration is unavailable, probe the curated base names.
  }
  const ctx = document.createElement('canvas').getContext('2d')
  if (!ctx) return []
  return candidates.filter((name) => {
    const family = JSON.stringify(name)
    ctx.font = '24px ' + family + ',serif'
    const width = ctx.measureText('WiM0l_!').width
    ctx.font = '24px ' + family + ',monospace'
    return (
      width === ctx.measureText('WiM0l_!').width &&
      ctx.measureText('i').width === ctx.measureText('W').width
    )
  })
}

export function FontPicker({ family, field }) {
  const id = useId(),
    button = useRef(),
    popup = useRef(),
    input = useRef(),
    list = useRef()
  const [fonts, setFonts] = useState(null)
  const [query, search] = useState('')
  const [active, highlight] = useState(null)
  const [open, setOpen] = useState(false)
  const label = (name) => name || defaultLabel
  const rows = ['', ...fontChoices(fonts || [], FLOWMUX_FONTS, family)].filter((name) =>
    label(name).toLowerCase().includes(query.trim().toLowerCase()),
  )
  const index = Math.max(0, rows.indexOf(active))
  React.useLayoutEffect(() => {
    if (open) list.current.children[index]?.scrollIntoView({ block: 'nearest' })
  }, [index, open, fonts, query])
  function toggle(event) {
    const visible = event.newState === 'open'
    setOpen(visible)
    if (!visible) return
    search('')
    highlight(family || '')
    if (!fonts) installedFamilies().then(setFonts)
    input.current.focus({ preventScroll: true })
  }
  function choose(name) {
    popup.current.hidePopover()
    button.current.focus({ preventScroll: true })
    if (name !== undefined && name !== (family || '')) field('font_family', name || null)
  }
  function keys(e) {
    if (composing(e)) return
    if (e.key === 'Tab') {
      choose()
      return
    }
    if (!['ArrowDown', 'ArrowUp', 'Escape', 'Enter'].includes(e.key)) return
    e.preventDefault()
    e.stopPropagation()
    if (e.key === 'Escape') return choose()
    if (!rows.length) return
    if (e.key === 'Enter') return choose(rows[index])
    highlight(rows[(index + (e.key === 'ArrowDown' ? 1 : -1) + rows.length) % rows.length])
  }
  return (
    <>
      <label>
        Terminal font
        <button
          type="button"
          name="font_family"
          className="font-trigger"
          title="Choose terminal font"
          ref={button}
          popoverTarget={id}
          aria-haspopup="listbox"
          aria-expanded={open}
          aria-controls={id + '-list'}
          onKeyDown={(e) => {
            if (['ArrowDown', 'ArrowUp'].includes(e.key)) {
              e.preventDefault()
              popup.current.showPopover()
            }
          }}
        >
          <b>{label(family)}</b>
          <Icon name="down" />
        </button>
      </label>
      <div id={id} className="font-menu" ref={popup} popover="auto" onToggle={toggle}>
        <input
          type="search"
          ref={input}
          placeholder="Search"
          aria-label="Search terminal fonts"
          role="combobox"
          aria-controls={id + '-list'}
          aria-expanded={open}
          aria-activedescendant={rows.length ? id + '-' + index : undefined}
          autoComplete="off"
          value={query}
          onChange={(e) => {
            search(e.target.value)
            highlight(null)
          }}
          onKeyDown={keys}
        />
        <div
          ref={list}
          id={id + '-list'}
          role="listbox"
          aria-label="Terminal fonts"
          aria-busy={fonts === null}
        >
          {rows.map((name, i) => (
            <button
              type="button"
              role="option"
              key={name}
              id={id + '-' + i}
              tabIndex={-1}
              title={name === (family || '') ? 'Current font · ' + label(name) : undefined}
              aria-selected={name === (family || '')}
              className={i === index ? 'highlight' : ''}
              onPointerMove={() => highlight(name)}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => choose(name)}
            >
              {label(name)}
              {name === (family || '') && <Icon name="check" />}
            </button>
          ))}
          {!rows.length && fonts && <div role="status">No results</div>}
        </div>
      </div>
    </>
  )
}
