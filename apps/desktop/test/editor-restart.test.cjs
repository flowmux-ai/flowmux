// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const childProcess = require('node:child_process')
const { once } = require('node:events')

// Stand in for the native worker with an idle process the test can kill.
const children = []
const spawn = childProcess.spawn
childProcess.spawn = (_binary, _args, options) => {
  const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1e9)'], options)
  children.push(child)
  return child
}
const editors = require('../editor.cjs')
childProcess.spawn = spawn

test('A crashed editor worker reloads three times in a row, then waits for Retry', async (t) => {
  const tabs = new Map([['e', { kind: { type: 'editor', workspace_root: '/', session: {} } }]])
  const events = []
  const worker = editors(
    '/profile',
    tabs,
    (e) => events.push(e),
    () => {},
  )
  t.after(() => worker.stop())
  t.mock.method(console, 'warn', () => {})
  async function crash(epoch) {
    worker.handle({ id: 'e', epoch, action: 'mount' })
    const child = children.at(-1)
    child.kill()
    await once(child, 'close')
    return events.pop()
  }
  for (let epoch = 1; epoch <= 3; epoch++)
    assert.deepEqual(await crash(epoch), { editor: 'e', epoch, restart: true })
  const stopped = await crash(4)
  assert.equal(stopped.stopped, true)
  assert.match(stopped.warning, /Retry/)
  worker.handle({ id: 'e', epoch: 4, action: 'retry' })
  assert.deepEqual(await crash(5), { editor: 'e', epoch: 5, restart: true })
  assert.equal(children.length, 5)
})
