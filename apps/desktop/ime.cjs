// SPDX-License-Identifier: GPL-3.0-or-later
// xterm 6 sends composed text from timers. A key or a second composition that
// arrives first makes it send a syllable twice or drop it, and text that an IME
// commits with a separate insertText is sent by two paths. Send each part of the
// textarea once, as soon as it is final.
function composeOnce(term) {
  const core = term._core
  const helper = core?._compositionHelper
  if (
    typeof core?._inputEvent !== 'function' ||
    ['compositionstart', 'compositionupdate', 'compositionend', 'keydown'].some((k) => typeof helper?.[k] !== 'function')
  )
    throw Error('Review xterm composition handling before updating')
  const area = helper._textarea
  const start = helper.compositionstart
  const input = core._inputEvent
  const emit = (text) => text && core.coreService.triggerDataEvent(text, true)
  let from = 0,
    early = '',
    watch = null,
    processed = false
  // Text can follow a composition, or a 229 keydown, without a key of its own.
  function expect(edits) {
    watch = { text: area.value, edits, timer: setTimeout(settle, 0) }
  }
  function settle() {
    if (!watch) return
    const { text: old, edits, timer } = watch
    clearTimeout(timer)
    watch = null
    const text = area.value
    if (text.length > old.length) emit(text.startsWith(old) ? text.slice(old.length) : text.replace(old, ''))
    else if (edits && text.length < old.length) emit('\x7f')
    else if (edits && text !== old) emit(text)
  }
  function hide() {
    helper._isComposing = false
    helper._compositionView.classList.remove('active')
  }
  helper.compositionstart = () => {
    settle()
    from = area.value.length
    early = ''
    start.call(helper)
  }
  helper.compositionend = () => {
    settle()
    hide()
    const text = area.value.slice(from)
    // A key that ended the composition has already sent this text.
    emit(early && text.startsWith(early) ? text.slice(early.length) : text)
    early = ''
    from = area.value.length
    expect(false)
  }
  helper.keydown = (e) => {
    const pending = helper._isComposing || watch
    // Modifiers and Caps Lock leave a composition open.
    if (pending && [16, 17, 18, 20].includes(e.keyCode)) return false
    processed = e.keyCode === 229
    if (helper._isComposing) {
      if (e.keyCode === 229) return false
      hide()
      early = area.value.slice(from)
      emit(early)
      return true
    }
    settle()
    if (e.keyCode !== 229) return true
    expect(true)
    return false
  }
  core._inputEvent = (e) => {
    const sent = input.call(core, e)
    if (sent && watch) watch.text = area.value
    // The IME took the key, so xterm waits for a timer that has already run.
    else if (!sent && !watch && processed && e.inputType === 'insertText') emit(e.data)
    return sent
  }
}
module.exports = { composeOnce }
