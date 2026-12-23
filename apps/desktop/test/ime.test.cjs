// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const { composeOnce } = require('../ime.cjs')
// Event orders were recorded with ibus-hangul on GNOME Wayland. `seen` stands
// for xterm's keydown gate, which leaves insertText to the composition helper.
function terminal(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const sent = []
  const area = { value: '' }
  const core = {
    seen: false,
    coreService: { triggerDataEvent: (text) => sent.push(text) },
    _inputEvent(e) {
      if (this.seen) return false
      sent.push(e.data)
      return true
    },
    _compositionHelper: {
      _textarea: area,
      _compositionView: { classList: { add() {}, remove() {} } },
      _isComposing: false,
      compositionstart() { this._isComposing = true },
      compositionupdate() {},
      compositionend() {},
      keydown() {},
    },
  }
  composeOnce({ _core: core })
  const ime = core._compositionHelper
  const key = (keyCode) => ime.keydown({ keyCode })
  return {
    sent, area, core, ime, key,
    compose(...steps) {
      const base = area.value
      ime.compositionstart()
      for (const step of steps) area.value = base + step
    },
    insert(data) {
      area.value += data
      core._inputEvent({ data, inputType: 'insertText' })
    },
    // The browser also leaves the space in the textarea.
    space() {
      if (key(32)) sent.push(' ')
      area.value += ' '
    },
    run: () => t.mock.timers.runAll(),
    text: () => sent.join(''),
  }
}
test('Hangul syllables and spaces are sent once when timers run late', (t) => {
  const x = terminal(t)
  for (const word of ['안녕', '지금', '이']) {
    for (const c of word) {
      x.compose(c)
      x.ime.compositionend()
    }
    x.space()
  }
  x.run()
  assert.equal(x.text(), '안녕 지금 이 ')
})
test('A commit split into an empty composition and insertText is sent once', (t) => {
  // Native Wayland has no keydown for these keys; other platforms report 229.
  for (const seen of [false, true]) {
    for (const late of [false, true, 'before']) {
      const x = terminal(t)
      x.core.seen = seen
      if (seen) x.key(229)
      x.compose('지', '직', '')
      if (seen) x.key(229)
      x.ime.compositionend()
      if (late === 'before') x.run()
      x.insert('지')
      if (!late) x.run()
      x.compose('그', '금')
      x.ime.compositionend()
      x.space()
      x.run()
      assert.equal(x.text(), '지금 ', JSON.stringify({ seen, late }))
      t.mock.timers.reset()
    }
  }
})
test('A key that ends a composition does not send it again', (t) => {
  const x = terminal(t)
  x.compose('글')
  assert.equal(x.key(17), false)
  assert.equal(x.text(), '')
  assert.equal(x.key(37), true)
  x.ime.compositionend()
  x.run()
  assert.equal(x.text(), '글')
  x.compose('한')
  assert.equal(x.key(13), true)
  x.area.value = ''
  x.ime.compositionend()
  x.run()
  assert.equal(x.text(), '글한')
})
test('Punctuation after 229 is kept, and clearing the textarea on blur sends nothing', (t) => {
  const x = terminal(t)
  x.core.seen = true
  x.key(229)
  x.insert('.')
  x.compose('가')
  x.ime.compositionend()
  x.insert('!')
  x.run()
  assert.equal(x.text(), '.가!')
  x.compose('나')
  x.ime.compositionend()
  x.area.value = ''
  x.run()
  assert.equal(x.text(), '.가!나')
  x.area.value = 'ab'
  x.key(229)
  x.area.value = 'a'
  x.run()
  assert.equal(x.text(), '.가!나\x7f')
})
