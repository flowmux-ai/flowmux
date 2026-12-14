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
