// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')

module.exports = async ({ win, js, count, context, base }) => {
  const view = win.contentView.children.find((v) => v.webContents?.getURL() === base + '/a')
  const wc = view.webContents
  const until = async (check, message) => {
    for (let i = 0; i < 100; i++) {
      if (await check()) return
      await delay(30)
    }
    assert.ok(await check(), message)
  }
  // HTML fullscreen resolves before macOS finishes switching Spaces.
  let nativeFullscreen = false
  if (process.platform === 'darwin') {
    win.on('enter-full-screen', () => (nativeFullscreen = true))
    win.on('leave-full-screen', () => (nativeFullscreen = false))
  }
  const fullBounds = () => {
    const [width, height] = win.getContentSize()
    assert.deepEqual(view.getBounds(), { x: 0, y: 0, width, height })
  }
  const enter = async () => {
    await wc.executeJavaScript('document.documentElement.requestFullscreen().then(()=>true)', true)
    await until(() => wc.executeJavaScript('!!document.fullscreenElement'), 'entered fullscreen')
    if (process.platform === 'darwin')
      await until(() => nativeFullscreen, 'native window entered fullscreen')
    else await delay(150)
    fullBounds()
  }
  const menu = async () => {
    await context('.pane:has(.web-pane) .tab.is-active')
    await count('dialog.menu', 1)
    await until(() => !view.getVisible(), 'menu covers fullscreen view')
    await count('.page-underlay', 1)
    assert.ok(view.getBounds().y >= 40, 'covered page fits shell pane')
  }
  const close = async () => {
    await js("document.querySelector('dialog').dispatchEvent(new Event('cancel'))")
    await count('dialog', 0)
    await until(() => view.getVisible(), 'uncovered view visible')
  }
  const input = async () => {
    wc.focus()
    await wc.executeJavaScript("window.fullscreenKey='';onkeydown=e=>fullscreenKey=e.key;true")
    wc.sendInputEvent({ type: 'keyDown', keyCode: 'Z' })
    wc.sendInputEvent({ type: 'keyUp', keyCode: 'Z' })
    await until(
      () => wc.executeJavaScript("fullscreenKey.toLowerCase()==='z'"),
      'page receives input',
    )
  }
  await enter()
  await menu()
  await close()
  fullBounds()
  await input()
  await js("document.querySelector('button[aria-label=Options]').click()")
  await count('dialog .options', 1)
  await until(() => !view.getVisible(), 'options cover fullscreen view')
  assert.ok(view.getBounds().y >= 40)
  await close()
  fullBounds()
  const [width, height] = win.getSize()
  win.setSize(width - 80, height - 60)
  // Resizing can temporarily cover the page while the renderer recomputes
  // pane bounds. Wait for the native view and the document to agree.
  await js('new Promise(done=>requestAnimationFrame(()=>requestAnimationFrame(()=>done(true))))')
  await until(async () => {
    const [w, h] = win.getContentSize()
    const rect = view.getBounds()
    return (
      view.getVisible() &&
      rect.x === 0 &&
      rect.y === 0 &&
      rect.width === w &&
      rect.height === h &&
      (await wc.executeJavaScript('!!document.fullscreenElement'))
    )
  }, 'visible HTML fullscreen view fills the resized window')
  fullBounds()
  const bounds =
    await js(`(()=>{const r=document.querySelector('.web-content').getBoundingClientRect();
    return {x:Math.round(r.x),y:Math.round(r.y),width:Math.round(r.width),height:Math.round(r.height)}})()`)
  await menu()
  assert.deepEqual(view.getBounds(), bounds)
  await wc.executeJavaScript('document.exitFullscreen().then(()=>true)')
  await until(() => wc.executeJavaScript('!document.fullscreenElement'), 'exited while covered')
  assert.equal(view.getVisible(), false)
  await close()
  await until(() => view.getBounds().y >= 40, 'normal pane bounds restored')
  const restored =
    await js(`(()=>{const r=document.querySelector('.web-content').getBoundingClientRect();
    return {x:Math.round(r.x),y:Math.round(r.y),width:Math.round(r.width),height:Math.round(r.height)}})()`)
  assert.deepEqual(view.getBounds(), restored)
  await input()
  // Chromium may finish an approved fullscreen request after a menu has opened.
  await menu()
  wc.emit('enter-html-full-screen')
  assert.equal(view.getVisible(), false)
  assert.ok(view.getBounds().y >= 40, 'covered fullscreen entry retains pane bounds')
  wc.emit('leave-html-full-screen')
  await close()
  await input()
  if (process.platform === 'darwin') {
    // Re-enter during the preceding native exit. Press Escape while the next
    // Space is still animating. Both the document and the window must exit.
    await wc.executeJavaScript('document.documentElement.requestFullscreen().then(()=>true)', true)
    assert.equal(nativeFullscreen, false, 'previous Space exited before the second grant')
    await delay(150)
  } else await enter()
  wc.focus()
  wc.sendInputEvent({ type: 'keyDown', keyCode: 'Escape' })
  wc.sendInputEvent({ type: 'keyUp', keyCode: 'Escape' })
  await until(() => wc.executeJavaScript('!document.fullscreenElement'), 'Escape exits fullscreen')
  await until(() => !nativeFullscreen && !win.isFullScreen(), 'Escape exits native fullscreen')
  await until(() => view.getBounds().y >= 40, 'Escape restores pane bounds')
  assert.ok(view.getVisible())
  await input()
  console.log(
    'Fullscreen cover/uncover, covered exit and late entry preserve visibility, bounds and input',
  )
}
