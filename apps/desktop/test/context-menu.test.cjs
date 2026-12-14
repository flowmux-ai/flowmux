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
  assert.deepEqual(items(link, true), [['Open Link in New Tab', 'Download Linked File', 'Copy Link Address']])
  // Links in app text fields are not page links.
  assert.deepEqual(items(link, false), [])
  const image = { mediaType: 'image', srcURL: 'https://example.test/a.png' }
  assert.deepEqual(items(image, true), [['Save Image As…', 'Copy Image', 'Copy Image Address']])
  const field = { isEditable: true, editFlags: {} }
  assert.deepEqual(items(field, false), [
    ['Undo', 'Redo'],
    ['Cut', 'Copy', 'Paste', 'Select All'],
  ])
  assert.deepEqual(items({ selectionText: ' x ' }, false), [['Copy']])
  assert.deepEqual(items({ selectionText: '  ' }, false), [])
  assert.deepEqual(items({}, true), [['Back', 'Forward', 'Reload']])
})
