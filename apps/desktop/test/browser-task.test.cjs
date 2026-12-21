// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const BrowserTask = require('../browser-task.cjs')
const { remote } = require('../automation.cjs')
const make = () => new BrowserTask('A', () => {})
test('Task details are atomic and previous UI events cannot restart or stop another task', () => {
  const c = make()
  const { task_id: id, revision } = c.control(null, 'start')
  c.update(id, { name: '준비', step: 'a' })
  assert.throws(() => c.update(id, { name: 'discard', step: 'x'.repeat(501) }))
  assert.equal(c.status().details.name, '준비')
  c.update(id, { step: '', waiting: '💡'.repeat(500) })
  assert.equal(c.status().details.step, '')
  c.control(id, 'handoff')
  c.user(id, revision, 'resume')
  assert.equal(c.state, 'user_needed')
  assert.throws(() => c.control(id, 'resume'))
  c.user(id, c.revision, 'stop')
  c.user(id, c.revision, 'clear')
  c.control(null, 'start')
  c.user(id, c.revision, 'stop')
  assert.equal(c.state, 'running')
  assert.equal(c.status().details.waiting, null)
})
test('Task keeps at most 20 results and 64 native events per tab', () => {
  const c = make()
  c.control(null, 'start')
  for (let i = 0; i < 70; i++) {
    c.record('navigation', i)
    c.result({ key: i })
  }
  assert.equal(c.events.length, 64)
  assert.equal(c.events[0].sequence, 7)
  assert.equal(c.results.length, 20)
  assert.equal(c.results[0].key, 50)
  c.result({ key: 65, title: 'done' })
  assert.equal(c.results.length, 20)
  assert.equal(c.results.at(-1).title, 'done')
})
test('Handoff during script preparation cancels the mutation before Chromium receives it', async () => {
  const c = make(),
    other = make()
  const { task_id: task } = c.control(null, 'start')
  let dispatch = 0,
    finish
  const ready = new Promise((resolve) => {
    finish = resolve
  })
  const wc = {
    isDestroyed: () => false,
    executeJavaScriptInIsolatedWorld: () => {
      dispatch++
      return { ok: 'ok' }
    },
  }
  const tab = { control: c, generation: 1, view: { webContents: wc } }
  const ctx = {
    id: 'A',
    task,
    tabs: new Map([['A', tab]]),
    query: { verb: 'browser_click' },
    valid: () => true,
    compile: () => ready,
  }
  const result = remote(ctx)
  assert.equal(c.busy, true)
  assert.throws(() => other.admit(null, true), /progress/)
  other.admit(null, false)()
  c.control(task, 'handoff')
  c.user(task, c.revision, 'resume')
  assert.equal(c.state, 'user_needed')
  finish({ code: 'true' })
  await assert.rejects(result, /changed/)
  assert.equal(dispatch, 0)
  assert.equal(c.busy, false)
  other.admit(null, true)()
})
test('A resized browser remeasures the target before sending a single click', async () => {
  const scripts = []
  const events = []
  const wc = {
    isDestroyed: () => false,
    getBackgroundThrottling: () => false,
    getZoomFactor: () => 1.25,
    executeJavaScriptInIsolatedWorld(_, [{ code }]) {
      const step = code.match(/prepare|cancel|finish/)[0]
      scripts.push(step)
      if (step !== 'prepare') return { ok: 'ok' }
      const target = scripts.length === 1 ? { y: 59, height: 399 } : { y: 80, height: 533 }
      return { ok: JSON.stringify({ x: 100, width: 406, ...target }) }
    },
    sendInputEvent: (event) => events.push([event.type, event.x, event.y]),
  }
  const view = {
    webContents: wc,
    getVisible: () => true,
    getBounds: () => ({ width: 508, height: 666 }),
  }
  await remote({
    id: 'A',
    active: true,
    task: null,
    tabs: new Map([['A', { control: make(), generation: 1, view }]]),
    query: { verb: 'browser_click' },
    valid: () => true,
    compile: () => ({ code: 'prepare', cancel: 'cancel', finish: 'finish' }),
  })
  assert.deepEqual(scripts, ['prepare', 'cancel', 'prepare', 'finish'])
  assert.deepEqual(events, [
    ['mouseMove', 125, 100],
    ['mouseDown', 125, 100],
    ['mouseUp', 125, 100],
  ])
})
test(
  'A long browser poll blocks only its own tab until interrupted',
  { timeout: 2000 },
  async () => {
    const control = make()
    const { task_id: task } = control.control(null, 'start')
    const wc = {
      getURL: () => 'about:blank',
      isLoadingMainFrame: () => false,
      executeJavaScript: () => false,
    }
    const pending = remote({
      id: 'A',
      task,
      tabs: new Map([['A', { control, view: { webContents: wc } }]]),
      query: {
        verb: 'browser_wait',
        condition: { Js: 'false' },
        timeout_ms: 10000,
        poll_ms: 5000,
      },
      valid: () => true,
    })
    await new Promise((resolve) => setImmediate(resolve))
    assert.throws(() => control.admit(task, true), /progress/)
    make().admit(null, true)()
    control.user(task, control.revision, 'pause')
    await assert.rejects(pending, /target changed/)
    assert.equal(control.busy, false)
    make().admit(null, true)()
  },
)
test('A browser wait includes the time between layout creation and mounting its own tab', async () => {
  const tabs = new Map()
  const ctx = {
    id: 'A',
    task: null,
    tabs,
    query: { verb: 'browser_wait', condition: { Text: 'Save' }, timeout_ms: 1000, poll_ms: 20 },
    valid: () => true,
  }
  const pending = remote(ctx)
  const webContents = {
    getURL: () => 'about:blank',
    isLoadingMainFrame: () => false,
    executeJavaScriptInIsolatedWorld: () => ({ ok: true }),
  }
  tabs.set('A', { control: make(), view: { webContents } })
  assert.equal((await pending).browser_bool_result.value, true)
  tabs.clear()
  ctx.query.timeout_ms = 30
  assert.equal((await remote(ctx)).browser_bool_result.value, false)
  await assert.rejects(remote({ ...ctx, valid: () => false }), /live browser tab/)
})
test('Wait deadlines include probes sent to an unresponsive renderer', async () => {
  const control = make()
  const stalled = () => require('node:timers/promises').setTimeout(500, true)
  const wc = {
    getURL: () => 'about:blank',
    isLoadingMainFrame: () => false,
    executeJavaScript: stalled,
    executeJavaScriptInIsolatedWorld: async () => ({ ok: await stalled() }),
  }
  for (const condition of [{ Js: 'true' }, { Text: 'ready' }]) {
    const response = await remote({
      id: 'A',
      task: null,
      tabs: new Map([['A', { control, view: { webContents: wc } }]]),
      query: { verb: 'browser_wait', condition, timeout_ms: 50, poll_ms: 20 },
      valid: () => true,
    })
    assert.equal(response.browser_bool_result.value, false)
    assert.equal(control.busy, false)
  }
})
test('Finishing a receipt cannot release the native input held by a different tab', () => {
  const c = make()
  const finish = c.admit(null, true)
  c.releaseInput()
  assert.throws(() => c.admit(null, false), /progress/)
  const release = make().admit(null, true)
  finish()
  assert.throws(() => make().admit(null, true), /progress/)
  release()
})
test('Capture retries a discarded compositor surface once and only on the same page', async () => {
  let copies = 0
  const wc = {
    isDestroyed: () => false,
    getBackgroundThrottling: () => false,
    executeJavaScriptInIsolatedWorld: () => ({ ok: { width: 10, height: 10, scale: 1 } }),
    invalidate() {},
    capturePage() {
      copies++
      throw Error('UnknownVizError')
    },
  }
  const tab = { control: make(), generation: 1, view: { webContents: wc } }
  const capture = () =>
    remote({
      id: 'A',
      tabs: new Map([['A', tab]]),
      query: { verb: 'browser_screenshot', path: require('node:path').resolve('unused.png') },
      valid: () => true,
    })
  await assert.rejects(capture(), /UnknownVizError/)
  assert.equal(copies, 2)
  wc.invalidate = () => tab.generation++
  await assert.rejects(capture(), /target changed/)
  assert.equal(copies, 3)
})
test('Invalid receipt conditions and raw scripts fail before dispatch', async () => {
  const control = make()
  const tab = { control, generation: 1, view: { webContents: {} } }
  let submitted = 0
  const ctx = {
    id: 'A',
    task: null,
    tabs: new Map([['A', tab]]),
    query: { verb: 'browser_click' },
    valid: () => true,
    compile: () => {
      submitted++
    },
  }
  await assert.rejects(
    remote({ ...ctx, receipt: { condition: { Js: 'true' }, timeout_ms: 10 } }),
    /Unsupported/,
  )
  await assert.rejects(remote({ ...ctx, receipt: { timeout_ms: -1 } }), /timeout/)
  assert.equal(submitted, 0)
  assert.equal(control.busy, false)
})
