// SPDX-License-Identifier: GPL-3.0-or-later
import './tooltip.css'

const controls =
  'button[title], .swatches button, .agent-state, .agent-label[title], [role="img"][title], ' +
  '.notice-dot, .usage-spinner, .usage-strip [title], .chat-rail-gap, .color-preview [title]'

// One top-layer tooltip per document, including controls inside modal dialogs.
export function installTooltips(doc, selector = controls) {
  const tip = doc.createElement('div')
  tip.className = 'icon-tip'
  tip.popover = 'manual'
  tip.setAttribute('role', 'tooltip')
  doc.body.append(tip)
  const win = doc.defaultView
  let owner, timer
  function hide() {
    if (!owner) return
    clearTimeout(timer)
    owner = null
    tip.hidePopover()
    tip.textContent = ''
  }
  function show() {
    // Detached windows can receive pointerover without matching :hover.
    if (!owner.getClientRects().length) return hide()
    const text = owner.title || owner.getAttribute('aria-label')
    if (!text) return hide()
    tip.textContent = text
    tip.showPopover()
    const r = owner.getBoundingClientRect()
    const { width, height } = tip.getBoundingClientRect()
    const left = r.left + (r.width - width) / 2
    // A native browser view can cover everything below its toolbar.
    const above = r.top - height - 6
    const below = r.bottom + 6
    const up = above >= 4 && (owner.closest('.web-pane') || below + height > win.innerHeight - 4)
    tip.style.left = Math.max(4, Math.min(left, win.innerWidth - width - 4)) + 'px'
    tip.style.top = (up ? above : Math.min(below, win.innerHeight - height - 4)) + 'px'
  }
  function over(e) {
    if (e.buttons || e.pointerType === 'touch') return
    const target = e.target.closest(selector)
    if (target === owner) return
    hide()
    if (!target) return
    owner = target
    timer = setTimeout(show, 400)
  }
  function out(e) {
    if (owner && !owner.contains(e.relatedTarget)) hide()
  }
  const controller = new AbortController()
  const options = { capture: true, signal: controller.signal }
  doc.addEventListener('pointerover', over, options)
  doc.addEventListener('pointerout', out, options)
  doc.addEventListener('scroll', (e) => {
    if (owner && e.target.contains(owner)) hide()
  }, options)
  for (const event of ['pointerdown', 'keydown', 'dragstart'])
    doc.addEventListener(event, hide, options)
  win.addEventListener('blur', hide, options)
  win.addEventListener('resize', hide, options)
  return () => {
    controller.abort()
    clearTimeout(timer)
    tip.remove()
  }
}
