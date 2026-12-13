// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
const { app } = require('electron')

module.exports = async ({ win, js, count, capture, base, context, cmd, pane }) => {
  const page = win.contentView.children.find((v) => v.webContents?.getURL() === base + '/a')
  const wc = page.webContents
  const current = '.web-content .page-underlay'
  const baseline = process.env.FLOWMUX_TEST_COMPOSITE === 'still'
  const normal = wc.getMediaSourceId
  if (baseline)
    wc.getMediaSourceId = () => {
      throw Error('No tab stream')
    }
  const menu = async () => {
    await context('.pane:has(.web-pane) .tab.is-active')
    await count('dialog.menu', 1)
  }
  const close = async () => {
    await js(
      "window.testTrack=document.querySelector('video.page-underlay')?.srcObject?.getVideoTracks()[0]",
    )
    await js("document.querySelector('dialog.menu').dispatchEvent(new Event('cancel'))")
    await count('dialog', 0)
    await count(current, 0)
    assert.ok(page.getVisible())
    assert.ok(await js("!window.testTrack || window.testTrack.readyState==='ended'"))
    await js('delete window.testTrack')
  }
  const sample = async () => {
    const rows = []
    for (let i = 0; i < 5; i++) {
      await delay(110)
      rows.push(app.getAppMetrics().reduce((sum, p) => sum + p.memory.workingSetSize, 0))
    }
    return rows.sort((a, b) => a - b)[2]
  }
  const pixel = () =>
    js(`(()=>{
    const src=document.querySelector('${current}')
    if(!src||src.readyState<2)return []
    const c=document.createElement('canvas')
    c.width=c.height=1
    const ctx=c.getContext('2d')
    ctx.drawImage(src,16,16,1,1,0,0,1,1)
    return [...ctx.getImageData(0,0,1,1).data]
  })()`)
  const color = async (channel) => {
    for (let i = 0; i < 80; i++) {
      const p = await pixel()
      if (p[channel] > 200 && p[2 - channel] < 50) return true
      await delay(30)
    }
    return false
  }
  wc.setBackgroundThrottling(false)
  await wc.executeJavaScript(`{
    const box=document.createElement('div')
    box.id='marker'
    box.style='position:fixed;left:0;top:0;background:red;width:100%;height:54px;color:white;font:600 19px system-ui;text-align:center;line-height:54px'
    box.textContent='Project status'
    document.body.style.paddingTop='44px'
    document.body.appendChild(box)
    true
  }`)
  await delay(350)
  const before = await sample()
  await menu()
  await count(current, 1)
  assert.ok(await color(0), 'expected the initial red frame')
  const open = await sample()
  await wc.executeJavaScript("document.querySelector('#marker').style.background='blue';true")
  await delay(350)
  const changed = baseline ? (await pixel())[2] > 200 : await color(2)
  const kind = await js("document.querySelector('" + current + "').tagName")
  await close()
  for (let i = 0; i < 10; i++) {
    await menu()
    await count(current, 1)
    await delay(130)
    await close()
    await delay(80)
  }
  await delay(600)
  const after = await sample()
  console.log(
    'Overlay measurements',
    JSON.stringify({ kind, changed, before, open, after, unit: 'KiB', bounds: page.getBounds() }),
  )
  wc.getMediaSourceId = normal
  assert.equal(changed, !baseline)
  assert.equal(kind, baseline ? 'CANVAS' : 'VIDEO')
  if (baseline) return
  wc.setBackgroundThrottling(true)
  await menu()
  await count('video.page-underlay', 1)
  assert.ok(
    await js(`(()=>{
    const v=document.querySelector('video.page-underlay')
    return !v.srcObject.getAudioTracks().length && v.muted && v.videoWidth*v.videoHeight<=1500000 &&
      v.srcObject.getVideoTracks()[0].getSettings().frameRate<=30
  })()`),
  )
  await capture('browser-overlay-first')
  await wc.executeJavaScript("document.querySelector('#marker').style.background='red';true")
  assert.ok(await color(0))
  await capture('browser-overlay-next')
  await close()
  assert.equal(wc.getBackgroundThrottling(), true)
  // If the stream cannot be issued, retain the limited single-image path.
  wc.getMediaSourceId = () => {
    throw Error('Unavailable')
  }
  wc.setBackgroundThrottling(false)
  wc.invalidate()
  await delay(220)
  await menu()
  await count('canvas.page-underlay', 1)
  assert.ok(await color(0))
  await close()
  wc.getMediaSourceId = normal
  wc.setBackgroundThrottling(true)
  console.log('Live tab, 10 release cycles, audio exclusion, throttling and still fallback passed')
  // Exercise two independent subscriptions, including a menu dismissed
  // before the renderer has received its stream.
  const second = JSON.parse(
    await cmd('open', base + '/b', '--pane', pane, '--json'),
  ).browser_pane_opened
  await count('.web-pane', 2)
  assert.equal(await cmd('wait', 'pane:' + second.pane, '--ready-state', 'complete'), 'true')
  const other = win.contentView.children.find((v) => v.webContents?.getURL() === base + '/b')
  await other.webContents.executeJavaScript("document.body.style.background='blue';true")
  const colors = async () =>
    js(`Array.from(document.querySelectorAll('video.page-underlay'),v=>{
    const ctx=document.createElement('canvas').getContext('2d')
    ctx.drawImage(v,16,16,1,1,0,0,1,1)
    const [r,g,b]=ctx.getImageData(0,0,1,1).data
    return [v.closest('.pane').dataset.pane,r>200&&b<50?'red':b>200&&r<50?'blue':'other']
  })`)
  const check = async (a, b) => {
    for (let i = 0; i < 75; i++) {
      const rows = Object.fromEntries(await colors())
      if (rows[pane] === a && rows[second.pane] === b) return
      await delay(40)
    }
    assert.deepEqual(Object.fromEntries(await colors()), { [pane]: a, [second.pane]: b })
  }
  for (let i = 0; i < 10; i++) {
    await menu()
    await close()
    await menu()
    await count('video.page-underlay', 2)
    await check('red', 'blue')
    await wc.executeJavaScript("document.querySelector('#marker').style.background='blue';true")
    await other.webContents.executeJavaScript("document.body.style.background='red';true")
    await check('blue', 'red')
    await wc.executeJavaScript("document.querySelector('#marker').style.background='red';true")
    await other.webContents.executeJavaScript("document.body.style.background='blue';true")
    await check('red', 'blue')
    await js(
      "window.testTracks=Array.from(document.querySelectorAll('video.page-underlay'),v=>v.srcObject.getVideoTracks()[0])",
    )
    await close()
    assert.ok(await js("window.testTracks.every(t=>t.readyState==='ended')"))
    await js('delete window.testTracks')
    assert.ok(other.getVisible())
    assert.equal(wc.getBackgroundThrottling(), true)
    assert.equal(other.webContents.getBackgroundThrottling(), true)
  }
  console.log('10 fast dismiss cycles with two independently updating panes released both tracks')
}
