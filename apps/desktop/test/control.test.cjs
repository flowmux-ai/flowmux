// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { randomUUID } = require('node:crypto')
const { promisify } = require('node:util')
const { execFile } = require('node:child_process')
const { control, answer } = require('../control.cjs')
const id = randomUUID(),
  pane = randomUUID(),
  tab = randomUUID()
const layout = {
  current: id,
  spaces: [
    {
      id,
      name: 'Flowmux',
      root: {
        kind: 'leaf',
        id: pane,
        content: {
          active: tab,
          surfaces: [{ id: tab, title: 'Shell', kind: { type: 'terminal', cwd: process.cwd() } }],
        },
      },
    },
  ],
}
test('IPC resolves only live targets', () => {
  const sent = []
  const send = (q) => sent.push(q)
  assert.ok(answer({ verb: 'surface_focus', surface: tab, pane: randomUUID() }, layout, send).error)
  assert.equal(answer({ verb: 'surface_focus', surface: tab, pane }, layout, send), 'ok')
  assert.deepEqual(sent, [{ op: 'activate', id: tab }])
})
test(
  'Existing Flowmux CLI reads preview IPC',
  { skip: !process.env.FLOWMUX_TEST_CLI },
  async (t) => {
    const ctl = control(
      () => layout,
      () => {},
      () => {},
    )
    t.after(() => ctl.close())
    for (const args of [['ping'], ['tree'], ['workspace', 'ls'], ['workspace', 'current']]) {
      const { stdout } = await promisify(execFile)(process.env.FLOWMUX_TEST_CLI, args, {
        env: { ...process.env, FLOWMUX_SOCKET_PATH: ctl.endpoint },
        timeout: 8000,
      })
      assert.ok(stdout.trim())
    }
  },
)
