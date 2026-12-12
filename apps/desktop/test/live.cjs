// SPDX-License-Identifier: GPL-3.0-or-later
// Integration harness for an isolated app window, never an existing session.
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async (win) => {
  const wc = win.webContents
  const capture = async (label) => {
    if (!process.env.FLOWMUX_CAPTURE) return
    await delay(700)
    await wc.capturePage(undefined, { stayHidden: true, stayAwake: true })
    wc.invalidate()
    await delay(350)
    const image = await wc.capturePage(undefined, { stayHidden: true, stayAwake: true })
    require('node:fs').writeFileSync(
      require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, label + '.png'),
      image.toPNG(),
    )
  }
  const js = (s) => wc.executeJavaScript(s)
  const wait = async (expr) => {
    for (let i = 0; i < 220; i++) {
      if (await js(expr)) return
      await delay(50)
    }
    throw Error('Timeout: ' + expr + ' ' + (await js('document.body.innerText.slice(0,500)')))
  }
  const click = async (title) => {
    const q = 'document.querySelector(\'button[title="' + title + '"]\')'
    await wait(q + '!=null')
    await js(q + '.click()')
  }
  const count = (selector, n) =>
    wait('document.querySelectorAll(' + JSON.stringify(selector) + ').length===' + n)
  const context = (selector) =>
    js(
      'document.querySelector(' +
        JSON.stringify(selector) +
        ').dispatchEvent(new MouseEvent("contextmenu",{bubbles:true,clientX:90,clientY:72}))',
    )
  await count('.xterm', 1)
  await wait('document.activeElement.classList.contains("xterm-helper-textarea")')
  await click('Add tab')
  await count('.tab', 2)
  await js(
    'document.querySelector(".tab.is-active [role=tab]").dispatchEvent(new MouseEvent("dblclick",{bubbles:true}))',
  )
  await count('dialog[open] input', 1)
  await js(
    'document.querySelector("dialog input").value="한글 탭";document.querySelector("dialog form").requestSubmit()',
  )
  await wait('document.querySelector(".tab.is-active").innerText.includes("한글 탭")')
  await context('.tab.is-active')
  await wait('document.querySelector("dialog")?.innerText.includes("Copy session ID")')
  await js('document.querySelector("dialog").dispatchEvent(new Event("cancel",{cancelable:true}))')
  await count('dialog', 0)
  await wait('document.activeElement.classList.contains("xterm-helper-textarea")')
  await click('Split right')
  await count('.pane', 2)
  await click('Maximize pane')
  await count('.pane', 1)
  await click('Restore pane')
  await count('.pane', 2)
  await click('Split down')
  await count('.pane', 3)
  await click('Pane actions')
  await wait('document.querySelector("dialog")?.innerText.includes("Close Pane")')
  await capture('panes')
  await js('document.querySelector("dialog").dispatchEvent(new Event("cancel"))')
  await count('dialog', 0)
  await click('Toggle Code Review')
  await count('.review', 1)
  await click('Back to previous tab')
  await count('.xterm', 3)
  await click('New workspace')
  await count('.workspace', 2)
  await context('.workspace.active')
  await wait('document.querySelector("dialog")?.innerText.includes("Change color")')
  assert.deepEqual(
    await js(`Array.from(document.querySelectorAll('[role="menuitem"]'),x=>x.innerText.trim())`),
    [
      'Change tab name',
      'Change color…',
      'Close tab',
      'Close all tabs',
      'Show in folder',
      'Copy path',
    ],
  )
  await js(
    'document.querySelector("dialog").dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowDown",bubbles:true}))',
  )
  await wait('document.activeElement.innerText.includes("Change color")')
  await js('document.activeElement.click()')
  await count('dialog.color', 1)
  await js(
    'document.querySelector("dialog input").value="#3273ff";document.querySelector("dialog form").requestSubmit()',
  )
  await wait(
    'document.querySelector(".workspace.active").style.getPropertyValue("--stripe")==="#3273ff"',
  )
  await count('dialog', 0)
  await click('Close tab')
  await wait('document.querySelector("dialog")?.innerText.includes("Close workspace?")')
  assert.equal(await js('document.activeElement.innerText'), 'Cancel')
  await capture('confirm')
  await js('document.querySelector(".actions button").click()')
  await count('dialog', 0)
  await count('.workspace', 2)
  await js(`{
    const transfer=new DataTransfer()
    const [target,source]=document.querySelectorAll('.workspace')
    source.dispatchEvent(new DragEvent('dragstart',{bubbles:true,dataTransfer:transfer}))
    target.dispatchEvent(new DragEvent('drop',{bubbles:true,dataTransfer:transfer,clientY:1}))
 }`)
  await wait("document.querySelector('.workspace').classList.contains('active')")
  await js("document.querySelectorAll('.ws-target')[1].click()")
  await count('.pane', 3)
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'p',ctrlKey:true,metaKey:true,shiftKey:true,bubbles:true}))",
  )
  await count('dialog.palette', 1)
  await wait("document.activeElement.nodeName==='INPUT'")
  await js('document.querySelector("dialog").dispatchEvent(new Event("cancel"))')
  await count('dialog', 0)
  console.log('Live desktop integration passed')
}
