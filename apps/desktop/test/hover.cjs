// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')

module.exports = async function hover(wc, js, wait, selector, expected, frame = 'document') {
  const target = frame + '.querySelector(' + JSON.stringify(selector) + ')'
  const [x, y] = await js(`((el) => {
    const r = el.getBoundingClientRect()
    const offset = el.ownerDocument.defaultView.frameElement?.getBoundingClientRect()
    return [Math.round(r.x + r.width/2 + (offset?.x || 0)), Math.round(r.y + r.height/2 + (offset?.y || 0))]
  })(${target})`)
  wc.sendInputEvent({ type: 'mouseMove', x, y })
  const tip = frame + '.querySelector(".icon-tip:popover-open")'
  await wait(tip + '?.textContent === ' + JSON.stringify(expected))
  assert.ok(await js(`((el) => {
    const r = el.getBoundingClientRect(), win = el.ownerDocument.defaultView
    return r.left >= 0 && r.top >= 0 && r.right <= win.innerWidth && r.bottom <= win.innerHeight && r.height > 0
  })(${tip})`))
  wc.sendInputEvent({ type: 'mouseMove', x: 1, y: 1 })
  await wait('!' + tip)
}
