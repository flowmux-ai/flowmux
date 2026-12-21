// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
module.exports = async ({ js, post, click, count, capture, wait, signals }) => {
  post({ presence: signals[0], name: 'codex', status: 'done', detail: '탭 전환 회귀 테스트 6개 통과' })
  post({ presence: signals[1], name: 'claude', status: 'blocked', detail: 'Allow command · npm run build?' })
  const working = (progress) => post({ presence: signals[2], name: 'codex', status: 'working', progress })
  working('Checking files')
  await click('AgentOffice')
  await count('.office-room', 4)
  await count('.office-name', 5)
  await count('.office-canvas', 4)
  await count('.office-bubble[data-status=blocked]', 1)
  await count('.office-bubble[data-status=working]', 1)
  const bubble = "document.querySelector('.office-bubble[data-status=working]')"
  await wait(bubble + "?.innerText.includes('Checking files')")
  working('에디터 미리보기에서 외부 변경 사항이 반영되는지 확인하고 있습니다.\nCommand · npm run test:ui')
  await wait(bubble + "?.innerText.includes('npm run test:ui')")
  assert.ok(await js(bubble + ".querySelector('span').offsetHeight >= 36"))
  assert.ok(await js("document.querySelector('.office-bubble[data-status=blocked]').innerText.includes('npm run build')"))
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
  await count('.office-bubble[data-status=blocked]', 1)
  await count('.office-bubble[data-status=working]', 1)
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
  const chat = signals[1]
  post({ chat, name: 'claude', status: 'working', automatic: 'private prompt' })
  const step = detail => post({ chat, work: { id: 'plan', kind: 'plan', title: 'Plan', detail } })
  step('✓ 코드 검사\n→ 미리보기 동작 확인')
  post({ chat, work: { id: 'read', kind: 'read', title: 'Read · src/editor.js', running: true, detail: 'private output' } })
  await wait(bubble + "?.innerText.includes('Read · src/editor.js')")
  step('→ 편집기 탭 복원 테스트')
  await wait(bubble + "?.innerText.includes('편집기 탭 복원 테스트')")
  assert.doesNotMatch(await js(bubble + '.innerText'), /private|미리보기 동작 확인|npm run build/)
  await capture('office-live-work')
  post({ chat, work: { id: 'read', running: false } })
  step('✓ 편집기 탭 복원 테스트')
  post({ chat, delta: '미리보기 상태 유지 확인 중\n' + 'a'.repeat(300) })
  await wait(bubble + "?.innerText.includes('미리보기 상태 유지 확인 중')")
  await js("document.querySelector('.teammate[data-status=working]').focus()")
  await wait(bubble + ".querySelector('span').offsetHeight > 72")
  assert.ok(await js(bubble + ".querySelector('span').scrollWidth <= " + bubble + ".clientWidth"))
  assert.ok(await fits())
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
