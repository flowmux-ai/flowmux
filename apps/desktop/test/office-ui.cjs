// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
module.exports = async ({ js, post, click, count, capture, wait, signals }) => {
  await click('AgentOffice')
  await count('.office-room', 4)
  await count('.office-name', 5)
  await count('.office-canvas', 4)
  await count('.office-bubble[data-status=blocked]', 1)
  await count('.office-bubble[data-status=working]', 1)
  assert.equal(
    await js("document.querySelector('.office-caption').innerText"),
    '4 offices · 5 teammates · 1 working · 1 need you · 3 resting',
  )
  const fits = () =>
    js(`(()=>{
    const overlaps=(a,b)=>a.left<b.right&&b.left<a.right&&a.top<b.bottom&&b.top<a.bottom
    for(const selector of ['.office-cell:not([hidden])','.office-bubble']){
      const rects=Array.from(document.querySelectorAll(selector),e=>e.getBoundingClientRect())
      if(rects.some((r,i)=>!r.width||r.left<0||r.right>innerWidth||r.top<0||r.bottom>innerHeight||rects.slice(i+1).some(b=>overlaps(r,b))))return false
    }
    return true
  })()`)
  assert.ok(await fits())
  const decoded = async () =>
    wait(`Array.from(document.querySelectorAll('.office-cell:not([hidden]) .office-canvas')).every(el=>{
      const c=document.createElement('canvas')
      c.width=c.height=32
      const ctx=c.getContext('2d')
      ctx.drawImage(el,0,0,32,32)
      return new Set(new Uint32Array(ctx.getImageData(0,0,32,32).data.buffer)).size>20
    })`)
  await decoded()
  await capture('office-map')
  await js("document.querySelector('dialog.office').style.cssText='width:540px;height:480px'")
  await wait("Array.from(document.querySelectorAll('.office-cell')).every(el=>el.clientWidth<300)")
  assert.ok(await fits())
  await capture('office-small')
  await js("document.querySelector('dialog.office').style.cssText=''")
  await wait("Array.from(document.querySelectorAll('.office-cell')).every(el=>el.clientWidth>400)")
  await js("document.querySelector('.office-sign').click()")
  await count('.office-cell:not([hidden]) .office-room', 1)
  await wait(
    "Array.from(document.querySelectorAll('.office-cell[hidden] canvas')).every(el=>el.width===1)",
  )
  await count('.teammate', 2)
  await count('.office-header button', 2)
  assert.ok(await fits())
  await js("document.querySelector('.teammate[data-status=done]').focus()")
  await count('.office-bubble[data-status=done]', 1)
  const times = [
    [5, 0, 'dawn'],
    [10, 1, 'day'],
    [17, 2, 'dusk'],
    [23, 3, 'night'],
  ]
  await js('window.OriginalDate=Date;true')
  try {
    for (const [hour, light, name] of times) {
      post({ suspended: true })
      await count('.office-map[data-paused=true]', 1)
      await js(
        'window.Date=class extends OriginalDate{getHours(){return ' +
          hour +
          '} getMinutes(){return 15}};true',
      )
      post({ suspended: false })
      await count('.office-map[data-paused=false]', 1)
      await wait("document.querySelector('.office-room').dataset.light==='" + light + "'")
      await decoded()
      await wait(`document.querySelector('.office-room').dataset.time==='${hour}-15'`)
      await capture('office-' + name)
    }
  } finally {
    await js('window.Date=OriginalDate;delete window.OriginalDate')
  }
  await js("document.querySelector('.office-header button:last-child').focus()")
  assert.ok(await js("document.activeElement.matches('.office-header button:last-child')"))
  await count('.office-bubble[data-status=done]', 0)
  await count('.office-bubble[data-status=blocked]', 1)
  await js("document.querySelector('.teammate[data-status=done]').focus()")
  assert.ok(await js("document.activeElement.matches('.teammate[data-status=done]')"))
  await count('.office-bubble[data-status=done]', 1)
  post({ presence: signals[1], name: 'claude', status: 'working' })
  await count('.teammate[data-status=working]', 1)
  await count('.office-bubble[data-status=blocked]', 0)
  await js("document.querySelector('.office-header button:last-child').click()")
  await count('.office-cell:not([hidden]) .office-room', 4)
  await decoded()
  await count('.teammate[data-status=idle]', 1)
  await js("document.querySelector('.teammate[data-status=idle]').click()")
  await count('dialog', 0)
  await wait(
    "document.querySelector('.tab.is-active').dataset.surface===" + JSON.stringify(signals[3]),
  )
  await click('AgentOffice')
  await count('.office-room', 4)
  await click('Back to workspace')
  await count('dialog', 0)
  console.log(
    'AgentOffice: four rooms, five agents, four local times, clock, focus, status and terminal return passed',
  )
}
