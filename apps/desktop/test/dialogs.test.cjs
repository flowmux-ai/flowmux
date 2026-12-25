// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const { EventEmitter } = require('node:events')
const { PageDialogs, DialogPending, whileReady, framePath } = require('../page-dialogs.cjs')

test('A loading frame must still belong to the same-origin tree of its tab', () => {
  function add(parent, origin = 'https://example.test') {
    const frame = { parent, origin, frames: [], isDestroyed: () => false }
    parent?.frames.push(frame)
    return frame
  }
  const root = add(null)
  const foreign = add(root, 'https://other.test')
  const local = add(root)
  const nested = add(local)
  assert.deepEqual(framePath(root, nested), [1, 0])
  assert.equal(framePath(root, add(foreign)), undefined)
  assert.equal(framePath(root, add(add(null))), undefined)
  assert.equal(framePath(root, undefined), undefined)
  assert.equal(framePath(root, root), undefined)
  assert.equal(framePath(root, add(local, 'null')), undefined)
  local.frames.shift()
  assert.equal(framePath(root, nested), undefined)
  const detached = add(local)
  detached.isDestroyed = () => true
  assert.equal(framePath(root, detached), undefined)
})

function fixture() {
  const wc = Object.assign(new EventEmitter(), {
    mainFrame: { origin: 'https://example.test:8123' },
    ipc: new EventEmitter(),
  })
  const changes = []
  const state = new PageDialogs(wc, (dialog) => changes.push(dialog))
  function show(kind = 'prompt', frame = wc.mainFrame) {
    const replies = []
    wc.ipc.emit(
      'browser:dialog',
      {
        senderFrame: frame,
        set returnValue(value) {
          replies.push(value)
        },
      },
      kind,
      'Message',
      'default',
    )
    return replies
  }
  return { wc, changes, state, show }
}
test('Only the initiating main frame can request a dialog and answers are one-shot', () => {
  const a = fixture(),
    b = fixture()
  assert.deepEqual(a.show('prompt', b.wc.mainFrame), [null])
  assert.deepEqual(a.show('unknown'), [null])
  const replies = a.show()
  assert.equal(a.changes[0].heading, 'example.test says')
  const request = { op: 'accept', id: a.state.current.id, text: 'edited' }
  const other = b.show()
  assert.throws(() => b.state.control(request), /stale/)
  assert.deepEqual(a.show(), [null])
  a.state.control(request)
  assert.throws(() => a.state.control(request), /stale/)
  a.state.cancel()
  assert.deepEqual(replies, ['edited'])
  assert.deepEqual(other, [])
  assert.equal(a.changes[1], null)
  assert.equal(a.state.current, null)
})
test('A site permission is granted once by the user and never by browser control', () => {
  const { wc, changes, state, show } = fixture()
  const answers = []
  state.ask('Allow camera?', 'Top-level page: https://example.test:8123', (v) => answers.push(v))
  assert.equal(changes.at(-1).heading, 'Allow camera?')
  state.ask('Allow location?', 'Busy', (v) => answers.push(v))
  assert.deepEqual(show(), [null])
  const id = state.current.id
  assert.throws(() => state.control({ op: 'accept', id }), /in the app/)
  state.control({ op: 'accept', id }, true)
  state.ask('Allow microphone?', 'Second', (v) => answers.push(v))
  state.control({ op: 'dismiss', id: state.current.id })
  state.ask('Allow clipboard?', 'Third', (v) => answers.push(v))
  wc.emit('did-start-navigation', {}, 'url', false, true)
  assert.deepEqual(answers, [false, true, false, false])
  assert.equal(state.current, null)
})
test('Sign in returns the entry once, only to the page that asked, and never through status', () => {
  const { changes, state } = fixture()
  const answers = []
  const ask = () => state.ask('Sign in to this site', 'https://a.test', (v) => answers.push(v), true)
  ask()
  const { id } = state.current
  assert.equal(changes.at(-1).credentials, true)
  const entry = { op: 'accept', id, username: 'user', password: '' }
  assert.throws(() => state.control(entry), /in the app/)
  assert.throws(() => state.control({ op: 'accept', id }, true), /user name and password/)
  state.control(entry, true)
  assert.deepEqual(answers, [{ username: 'user', password: '' }])
  assert.deepEqual(state.control({ op: 'status' }), { dialog: null })
  ask()
  state.control({ op: 'dismiss', id: state.current.id }, true)
  assert.equal(answers[1], null)
})
test('Navigation, crash and closing release pending dialog replies without leaking to a later document', () => {
  const { wc, state, show } = fixture()
  const first = show()
  wc.emit('did-start-navigation', {}, 'url', true, true)
  wc.emit('did-start-navigation', {}, 'url', false, false)
  assert.deepEqual(first, [])
  wc.emit('did-start-navigation', {}, 'url', false, true)
  assert.deepEqual(first, [null])
  const second = show()
  wc.emit('render-process-gone')
  assert.deepEqual(second, [null])
  const last = show()
  state.close()
  wc.emit('destroyed')
  assert.deepEqual(last, [null])
  assert.deepEqual(show(), [null])
})
test('Paused page interrupts all observers and removes waiters after success and failure', async () => {
  const { wc, state, show } = fixture()
  let run = 0
  const work = () => {
    run++
    return new Promise(() => {})
  }
  const tasks = [whileReady(wc, work), whileReady(wc, work)]
  show('confirm')
  await Promise.all(tasks.map((p) => assert.rejects(p, DialogPending)))
  await assert.rejects(whileReady(wc, work), DialogPending)
  assert.equal(run, 2)
  assert.equal(state.waiters.size, 0)
  state.cancel()
  assert.equal(await whileReady(wc, () => true), true)
  await assert.rejects(
    whileReady(wc, () => {
      throw Error('closed')
    }),
    /closed/,
  )
  assert.equal(state.waiters.size, 0)
})
