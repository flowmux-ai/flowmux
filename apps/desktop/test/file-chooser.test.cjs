// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fileChooser = require('../file-chooser.cjs')

function page(answer) {
  const calls = []
  let listener
  const driver = {
    attach() {},
    isAttached: () => true,
    on: (_name, fn) => (listener = fn),
    async sendCommand(method, params) {
      calls.push([method, params])
      if (method === 'DOM.resolveNode') return { object: { objectId: 'node' } }
      if (method === 'Runtime.callFunctionOn') return { result: { value: false } }
      return {}
    },
  }
  const wc = { debugger: driver, isDestroyed: () => false, getURL: () => 'https://example.test/' }
  const reports = []
  const files = fileChooser(wc, async () => answer, (_c, status) => reports.push(status))
  const open = async () => {
    listener({}, 'Page.fileChooserOpened', { mode: 'selectSingle', backendNodeId: 7 })
    await new Promise((resolve) => setTimeout(resolve, 10))
  }
  return { files, calls, reports, open }
}

test('Cancelling the native picker cancels the page chooser', async () => {
  const p = page(null)
  await p.open()
  assert.deepEqual(p.reports, ['waiting', 'cancelled'])
  assert.ok(p.calls.some(([, params]) => /new Event\('cancel'/.test(params?.functionDeclaration)))
  assert.equal((await p.files.control({ op: 'status' })).file_chooser, null)
})

test('A chooser left for the CLI stays pending', async () => {
  const p = page(undefined)
  await p.open()
  assert.deepEqual(p.reports, ['waiting'])
  assert.ok((await p.files.control({ op: 'status' })).file_chooser)
})

test('The native picker gets the accept filter and the input current file', async () => {
  const { filters } = fileChooser
  assert.equal(filters(''), undefined)
  assert.equal(filters('application/x-unknown+thing'), undefined)
  assert.deepEqual(filters('.PDF, image/jpeg, text/plain, application/json')[0].extensions, [
    'pdf',
    'jpg',
    'jpeg',
    'txt',
    'json',
  ])
  const [accepted, all] = filters('video/*')
  assert.ok(accepted.extensions.includes('mp4'))
  assert.deepEqual(all.extensions, ['*'])

  let shown
  const driver = {
    attach() {},
    isAttached: () => true,
    on: (_name, fn) => (driver.listener = fn),
    async sendCommand(method, params) {
      if (method === 'DOM.resolveNode') return { object: { objectId: 'node' } }
      if (method === 'DOM.getFileInfo') return { path: '/tmp/previous.png' }
      if (method === 'Runtime.callFunctionOn')
        return params.returnByValue
          ? { result: { value: [false, 'image/*'] } }
          : { result: { objectId: 'file' } }
      return {}
    },
  }
  const wc = { debugger: driver, isDestroyed: () => false, getURL: () => 'https://example.test/' }
  fileChooser(
    wc,
    async (chooser) => {
      shown = chooser
    },
    () => {},
  )
  driver.listener({}, 'Page.fileChooserOpened', { mode: 'selectSingle', backendNodeId: 7 })
  await new Promise((resolve) => setTimeout(resolve, 10))
  assert.equal(shown.file, '/tmp/previous.png')
  assert.ok(shown.filters[0].extensions.includes('png'))
})
