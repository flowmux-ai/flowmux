// SPDX-License-Identifier: GPL-3.0-or-later
// Linux run-ui supplies a private HOME with a synthetic Firefox database.
const assert = require('node:assert/strict')
module.exports = async ({ win, js, count, capture, wait, click, base }) => {
  const page = win.contentView.children.find(
    (v) => v.getVisible() && v.webContents?.getTitle() === 'Project A',
  )
  assert.ok(page)
  const wc = page.webContents
  const action = async (label, scope = '') => {
    const selector = JSON.stringify(scope + ' button')
    const el =
      '[...document.querySelectorAll(' +
      selector +
      ')].find(b=>b.innerText.trim()===' +
      JSON.stringify(label) +
      '&&!b.disabled)'
    await wait('!!' + el)
    await js(el + '.click()')
  }
  const account = () => wc.executeJavaScript("fetch('/fixture-account').then(r => r.status)")
  assert.equal(await account(), 401)
  await click('Browser tools')
  await action('Import cookies for this site')
  const section = 'section[aria-label="Import cookies"]'
  await count(section + ' select option', 2)
  await js(
    `{ const s=document.querySelector('${section} select');s.selectedIndex=1;s.dispatchEvent(new Event('change',{bubbles:true})) }`,
  )
  await wait(`document.querySelector('${section} .site-apply').disabled`)
  assert.equal((await wc.session.cookies.get({ url: base })).length, 0)
  await js(`document.querySelector('${section} input').click()`)
  await capture('import-consent')
  await action('Import cookies', section)
  await wait(`document.querySelector('${section}').innerText.includes('Imported 1 cookie.')`)
  const cookies = await wc.session.cookies.get({ url: base })
  assert.equal(await account(), 200)
  assert.equal(await wc.executeJavaScript("document.cookie.includes('sid=')"), false)
  const isolated = require('electron').session.fromPartition('isolated-gtk-import-test')
  assert.equal((await isolated.fetch(base + '/fixture-account')).status, 401)
  assert.equal(cookies[0].httpOnly, true)
  assert.equal(cookies[0].value, 'session-example')
  assert.equal(await js("document.body.innerText.includes('session-example')"), false)
  const reloaded = require('node:events').once(wc, 'did-finish-load')
  await action('Reload this page', section)
  await reloaded
  assert.equal(await account(), 200)
  await count(section, 0)
  await click('Browser tools')
  await action('Request a change to a page element')
  const feedback = 'section[aria-label="Element change request"]'
  await count(feedback, 1)
  await wait(`document.querySelector('${feedback}').innerText.includes('Select an element')`)
  // Opening the instructions resizes the native page asynchronously.
  await wait("document.querySelector('.web-content').getBoundingClientRect().height>120")
  let stable = 0
  for (let i = 0; i < 100 && stable < 3; i++) {
    const expected = await js(
      "(()=>{const r=document.querySelector('.web-content').getBoundingClientRect();return [r.width,r.height].map(Math.round)})()",
    )
    const viewport = await wc.executeJavaScript('[innerWidth,innerHeight]')
    const { width, height } = page.getBounds()
    stable =
      expected[0] === width &&
      expected[1] === height &&
      viewport[0] === width &&
      viewport[1] === height
        ? stable + 1
        : 0
    await new Promise((resolve) => setTimeout(resolve, 40))
  }
  assert.equal(stable, 3, 'Browser viewport did not settle inside the pane')
  const pt = await wc.executeJavaScript(
    "(()=>{const r=document.querySelector('button').getBoundingClientRect();return {x:Math.round(r.x+15),y:Math.round(r.y+6)}})()",
  )
  for (const type of ['mouseDown', 'mouseUp'])
    wc.sendInputEvent({ ...pt, type, button: 'left', clickCount: 1 })
  await count(feedback + ' img', 1)
  assert.equal(await wc.executeJavaScript('document.querySelector("#status").textContent'), 'Draft')
  await js(
    `{ const f=document.querySelector('${feedback} textarea'); Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(f,'저장 버튼을 크게');f.dispatchEvent(new Event('input',{bubbles:true})) }`,
  )
  await capture('element-request')
  await action('Copy request', feedback)
  await wait(`document.querySelector('${feedback}').innerText.includes('Request copied')`)
  const body = await require('electron').clipboard.readText()
  assert.match(body, /저장 버튼을 크게/)
  assert.match(body, /Screenshot file:/)
  assert.doesNotMatch(body, /hidden-password|session-example/)
  await action('Close', feedback)
  await count(feedback, 0)
  console.log(
    'Explicit Firefox consent and reviewed page element request passed through Browser tools',
  )
}
