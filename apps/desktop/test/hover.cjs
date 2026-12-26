// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')

module.exports = async function hover(wc, js, wait, selector, expected, frame = 'document') {
  const target = frame + '.querySelector(' + JSON.stringify(selector) + ')'
  const tip = frame + '.querySelector(".icon-tip:popover-open")'
  const shown = tip + '?.textContent === ' + JSON.stringify(expected)
  // A focus or layout change hides the tip until the pointer enters again.
  for (let attempt = 0; attempt < 5 && !(await js(shown)); attempt++) {
    wc.sendInputEvent({ type: 'mouseMove', x: 1, y: 1 })
    // Chromium merges moves within a frame, which would hide this exit.
    await wait('!' + target + '.matches(":hover")')
    const [x, y] = await js(`((el) => {
      const r = el.getBoundingClientRect()
      const offset = el.ownerDocument.defaultView.frameElement?.getBoundingClientRect()
      return [Math.round(r.x + r.width/2 + (offset?.x || 0)), Math.round(r.y + r.height/2 + (offset?.y || 0))]
    })(${target})`)
    wc.sendInputEvent({ type: 'mouseMove', x, y })
    for (let i = 0; i < 40 && !(await js(shown)); i++) await delay(50)
  }
  if (!(await js(shown)))
    assert.fail('No tooltip: ' + JSON.stringify(await js(`((el) => {
      const doc = el.ownerDocument, r = el.getBoundingClientRect()
      return { title: el.title, box: [r.x, r.y, r.width, r.height], hover: el.matches(':hover'), focus: doc.hasFocus(),
        top: doc.elementFromPoint(r.x + r.width/2, r.y + r.height/2)?.outerHTML.slice(0, 120), tip: ${tip}?.textContent }
    })(${target})`)))
  assert.ok(await js(`((el) => {
    const r = el.getBoundingClientRect(), win = el.ownerDocument.defaultView
    return r.left >= 0 && r.top >= 0 && r.right <= win.innerWidth && r.bottom <= win.innerHeight && r.height > 0
  })(${tip})`))
  wc.sendInputEvent({ type: 'mouseMove', x: 1, y: 1 })
  await wait('!' + tip)
}
