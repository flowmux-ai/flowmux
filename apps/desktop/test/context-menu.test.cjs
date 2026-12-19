// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const Module = require('node:module')
const load = Module._load
Module._load = (name, ...rest) => (name === 'electron' ? {} : load(name, ...rest))
const { items } = require('../context-menu.cjs')
Module._load = load

test('right-click menus follow the clicked content', () => {
  const link = { linkURL: 'https://example.test/', selectionText: '' }
  const inspect = ['Inspect Element']
  assert.deepEqual(items(link, true), [
    ['Open Link in New Tab', 'Download Linked File', 'Copy Link Address'],
    inspect,
  ])
  // Links in app text fields are not page links.
  assert.deepEqual(items(link, false), [])
  const image = { mediaType: 'image', srcURL: 'https://example.test/a.png' }
  assert.deepEqual(items(image, true), [
    ['Save Image As…', 'Copy Image', 'Copy Image Address'],
    inspect,
  ])
  const field = { isEditable: true, editFlags: {} }
  assert.deepEqual(items(field, false), [
    ['Undo', 'Redo'],
    ['Cut', 'Copy', 'Paste', 'Select All'],
  ])
  assert.deepEqual(items({ selectionText: ' x ' }, false), [['Copy']])
  assert.deepEqual(items({ selectionText: '  ' }, false), [])
  assert.deepEqual(items({}, true), [['Back', 'Forward', 'Reload'], inspect])
})

test('Video and audio menus offer player controls like WebKit', () => {
  const video = { mediaType: 'video', mediaFlags: { isPaused: true, isControlsVisible: true } }
  assert.deepEqual(items(video, true), [
    ['Play', 'Mute', 'Loop', 'Hide Controls', 'Enter Full Screen'],
    ['Save Video As…'],
    ['Inspect Element'],
  ])
  const audio = { mediaType: 'audio', mediaFlags: { isMuted: true } }
  assert.deepEqual(items(audio, true), [
    ['Pause', 'Unmute', 'Loop', 'Show Controls'],
    ['Save Audio As…'],
    ['Inspect Element'],
  ])
  assert.deepEqual(items(video, false), [])
})

test('Media actions target the clicked element in CSS pixels and respect its flags', () => {
  const { show, last } = require('../context-menu.cjs')
  const scripts = []
  const wc = {
    mainFrame: {},
    navigationHistory: { canGoBack: () => false, canGoForward: () => false },
    getZoomFactor: () => 2,
    executeJavaScriptInIsolatedWorld: (_world, [{ code }], gesture) => {
      scripts.push([code, gesture])
      return Promise.resolve()
    },
  }
  process.argv.push('--integration-test')
  try {
    show(
      wc,
      { mediaType: 'video', x: 40, y: 20, frame: wc.mainFrame, mediaFlags: {} },
      { page: true },
    )
  } finally {
    process.argv.pop()
  }
  last().run('Mute')
  assert.deepEqual(scripts, [])
  last().run('Pause')
  assert.equal(scripts.length, 1)
  assert.match(scripts[0][0], /m\.pause\(\).*elementsFromPoint\(20,10\)/)
  assert.equal(scripts[0][1], true)
})
