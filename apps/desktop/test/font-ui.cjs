// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs'),
  path = require('node:path'),
  assert = require('node:assert/strict')
module.exports = async ({ win, js, click, count, wait, capture }) => {
  const profile = process.env.FLOWMUX_DESKTOP_PROFILE
  const saved = () =>
    JSON.parse(fs.readFileSync(path.join(profile, 'options.json'), 'utf8')).font_family
  const trigger = "document.querySelector('button[name=font_family]')"
  const key = (key) =>
    js(
      `document.activeElement.dispatchEvent(new KeyboardEvent("keydown",{key:${JSON.stringify(key)},bubbles:true,cancelable:true}))`,
    )
  const search = (value) =>
    js(`{
    const input=document.activeElement
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value").set.call(input,${JSON.stringify(value)})
    input.dispatchEvent(new Event("input",{bubbles:true}))
  }`)
  await js(`{
    const p=OffscreenCanvasRenderingContext2D.prototype, original=p.measureText
    window.measured=[]
    p.measureText=function(text){
      if(text==='W') window.measured.push(this.font)
      return original.call(this,text)
    }
    true
  }`)
  await click('Options')
  await count('button[name=font_family]', 1)
  const open = async () => {
    await win.webContents.executeJavaScript(trigger + '.click()', true)
    await wait('document.activeElement.matches(".font-menu input")')
    await count('.font-menu [aria-busy=false]', 1)
  }
  if (process.env.FLOWMUX_TEST_REOPEN) {
    const name = saved()
    assert.ok(name)
    assert.equal(await js(trigger + '.textContent'), name)
    await open()
    assert.equal(
      await js('document.querySelector(".font-menu [aria-selected=true]").textContent'),
      name,
    )
    await search('System default')
    await key('Enter')
    await wait(trigger + '.textContent.includes("System default")')
    assert.equal(saved(), null)
    console.log('Font survived restart and reset to the theme default')
    return
  }
  const zoom = (value) =>
    js("window.flowmux.service({op:'options',options:{zoom_percent:" + value + "}})")
  // 11 pt, rounded to 8 pt at 75% zoom.
  const [zoomed, normal] = process.platform === 'darwin' ? [10.67, 11] : [14.22, 14.67]
  await zoom(75)
  await wait(`window.measured.some(font => Math.abs(parseFloat(font) - ${zoomed}) < 0.01)`)
  assert.ok(Math.abs(win.webContents.getZoomFactor() - 0.75) < 0.01)
  await zoom(100)
  await wait(`window.measured.some(font => Math.abs(parseFloat(font) - ${normal}) < 0.01)`)
  await open()
  const names = await js(
    'Array.from(document.querySelectorAll(".font-menu [role=option]"),el=>el.textContent)',
  )
  assert.match(names.shift(), /^System default/)
  assert.ok(names.length, 'Install a curated monospace family for the live font test')
  const installed = await win.webContents.executeJavaScript(
    'window.queryLocalFonts().then(f=>[...new Set(f.map(face=>face.family))])',
    true,
  )
  assert.ok(names.every((name) => installed.includes(name)))
  const variant = installed.find((name) => name.startsWith('Noto Sans Mono CJK '))
  if (variant) assert.ok(names.includes(variant))
  await capture('font-picker')
  const geometry = () =>
    js(`{
    const r=document.querySelector('.font-menu').getBoundingClientRect()
    r.left>=0 && r.top>=0 && r.bottom<=innerHeight && r.right<=innerWidth
  }`)
  assert.equal(await geometry(), true)
  await search('not-a-font')
  await count('.font-menu [role=option]', 0)
  await key('Escape')
  await count('.font-menu:popover-open', 0)
  await wait('document.activeElement.name==="font_family"')
  await count('dialog', 1)
  win.setContentSize(620, 390)
  await wait('innerWidth<=640')
  await open()
  await capture('font-narrow')
  assert.equal(await geometry(), true)
  const name = names.find((n) => n.endsWith('CJK KR')) || names[0]
  await search(name.toLowerCase())
  await key('ArrowDown')
  await key('ArrowUp')
  await key('Enter')
  await wait(trigger + '.textContent===' + JSON.stringify(name))
  assert.equal(saved(), name)
  await wait(
    `window.measured.some(font=>font.includes(${JSON.stringify(name)}) && font.includes("Noto Sans KR Variable"))`,
  )
  console.log(
    'Terminal font search, keyboard, narrow popup and xterm font measurement passed',
    names.length,
  )
}
