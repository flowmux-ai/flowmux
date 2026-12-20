// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')

module.exports = async ({ js, post, wait, count, click, capture, wc }) => {
  const events = process.env.FLOWMUX_TEST_OFFICE === 'events'
  const motion = async (value) =>
    wc.debugger.sendCommand('Emulation.setEmulatedMedia', {
      features: [{ name: 'prefers-reduced-motion', value }],
    })
  await motion('no-preference')
  const ids = []
  const status = (i, state) =>
    post({
      presence: ids[i],
      name: state ? (i % 2 ? 'claude' : 'codex') : undefined,
      status: state,
    })
  for (let i = 0; i < 7; i++) {
    const name = i % 2 ? 'claude' : 'codex'
    await js(
      `window.flowmux.send({op:'surface',kind:'chat',value:'${name}',pane:document.querySelector('.focused[data-pane]').dataset.pane})`,
    )
    await count('.tab', i + 2)
    ids.push(await js("document.querySelector('.tab.is-active').dataset.surface"))
  }
  for (let i = 0; i < 6; i++) status(i, 'idle')
  await count('.agent-entry', 6)
  // A failed worker must not turn a six-person workspace into two static rooms.
  await js(`{
    const Original = window.Worker
    window.Worker = class extends Original {
      constructor(...args) {
        if (args[1]?.name !== 'AgentOffice') return new Original(...args)
        window.Worker = Original
        throw Error('Test office startup failure')
      }
    }
    true
  }`)
  await click('AgentOffice')
  await wait("!!document.querySelector('.office-map [role=alert], .office-room')")
  assert.equal(await js("document.querySelectorAll('.office-room').length"), 0)
  await count('.office-map [role=alert] button', 7)
  await click('Retry AgentOffice')
  await count('.office-room[data-time]', 1)
  await count('.office-canvas', 1)
  await count('.teammate', 6)
  assert.equal(
    await js("getComputedStyle(document.querySelector('.office-room')).backgroundImage"),
    'none',
  )
  await capture('office-six')
  const agent = (i) => 'document.querySelector(\'.teammate[data-id="' + ids[i] + '"]\')'
  const first = agent(0)
  const point = '[' + first + '.style.left,' + first + '.style.top]'
  const initial = await js(point)
  status(0, 'working')
  await wait('Number(' + first + '.dataset.motion)&1')
  await wait('JSON.stringify(' + point + ')!==' + JSON.stringify(JSON.stringify(initial)))
  await capture('office-walk')
  await wait(first + '.dataset.motion==="0"')
  const desk = await js(point)
  assert.notDeepEqual(desk, initial)
  status(6, 'blocked')
  await count('.teammate', 7)
  await wait('Number(' + agent(6) + '.dataset.motion)&8')
  await count('.office-room', 1)
  await capture('office-arrival')
  status(6, null)
  await wait(agent(6) + '.disabled')
  await count('.teammate', 6)
  console.log('Six residents, walking, status, seventh arrival and departure passed')
  await motion('reduce')
  await wait("matchMedia('(prefers-reduced-motion: reduce)').matches")
  await wait(
    "Array.from(document.querySelectorAll('.teammate')).every(el=>!(Number(el.dataset.motion)&1))",
  )
  status(0, 'idle')
  await wait(first + '.dataset.status==="idle"')
  assert.equal(await js(first + '.dataset.motion'), '0')
  await motion('no-preference')
  if (events) {
    // Wall-clock resynchronization in a VM must not skip an entire visit.
    const start = performance.now()
    const observed = async (expr, seconds) => {
      const end = performance.now() + seconds * 1000
      while (performance.now() < end) {
        if (await js(expr)) return
        await delay(250)
      }
      throw Error('Not observed: ' + expr)
    }
    await observed('!!document.querySelector(\'.teammate[data-motion="2"]\')', 60)
    console.log('Visited a point of interest after', Math.round(performance.now() - start), 'ms')
    await capture('office-rest')
    const event = "document.querySelector('.office-room').dataset.event"
    // Native initial delay can reach 240 seconds before scheduling jitter.
    await observed(event + "!=='0'", 260)
    const kind = await js(event)
    console.log('Shared event', kind, 'after', Math.round(performance.now() - start), 'ms')
    if (kind === '2') await observed(event + "==='3'", 24)
    else await delay(9000)
    await capture('office-event')
    await observed(event + "==='0'", 45)
    console.log('Shared event finished')
  }
  await click('Back to workspace')
  await count('dialog', 0)
  console.log('Reduced motion settled immediately, office closed')
}
