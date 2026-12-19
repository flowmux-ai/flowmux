// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const { ipcMain } = require('electron')
module.exports = async function chatMenu({ js, wait, count, capture, draft }) {
  const transcript = "document.querySelector('.transcript')"
  const input = "document.querySelector('.compose textarea')"
  const menu = "[...document.querySelectorAll('dialog.menu [role=menuitem]')]"
  const labels = [
    'Copy',
    'Quote in Reply',
    'Paste',
    'Fork conversation',
    'View session flow',
    'Split Right',
    'Split Down',
    'Copy path',
    'Copy session ID',
    'Close Pane',
  ]
  async function selectReply() {
    await js(`{
      const t = ${transcript}
      t.focus()
      const selection = getSelection()
      const range = document.createRange()
      range.selectNodeContents(t.querySelector('.reply .chat-md p'))
      selection.removeAllRanges()
      selection.addRange(range)
    }`)
    assert.equal(await js('getSelection().toString()'), 'Parent response')
  }
  const open = async () => {
    await js(
      `${transcript}.dispatchEvent(new MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:480,clientY:194}))`,
    )
    await count('dialog.menu [role=menuitem]', labels.length)
  }
  const choose = async (label) => {
    await js(`${menu}.find(b=>b.innerText===${JSON.stringify(label)} && !b.disabled).click()`)
    await count('dialog.menu', 0)
  }
  const press = (key) =>
    js(
      `document.activeElement.dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,cancelable:true,key:${JSON.stringify(key)}}))`,
    )
  await js(`getSelection().removeAllRanges();${transcript}.focus()`)
  await open()
  assert.deepEqual(await js(menu + '.map(b=>b.innerText)'), labels)
  assert.deepEqual(
    await js(menu + '.filter(b=>b.disabled).map(b=>b.innerText)'),
    labels.slice(0, 2),
  )
  await wait("document.activeElement.innerText==='Paste'")
  await press('ArrowUp')
  await wait("document.activeElement.innerText==='Close Pane'")
  await press('Home')
  await wait("document.activeElement.innerText==='Paste'")
  await js("document.querySelector('dialog.menu').dispatchEvent(new Event('cancel'))")
  await wait('document.activeElement===' + transcript)

  // Inspect only isolated renderer IPC. Leave the system clipboard unchanged.
  const intercepted = ['desktop:copy', 'desktop:paste'].map((channel) => [
    channel,
    ipcMain.listeners(channel),
  ])
  const copied = []
  let pasted = false
  const copy = (_e, s) => copied.push(s)
  const paste = () => {
    pasted = true
  }
  for (const [channel, listeners] of intercepted)
    for (const listener of listeners) ipcMain.off(channel, listener)
  try {
    ipcMain.on('desktop:copy', copy)
    ipcMain.on('desktop:paste', paste)
    await selectReply()
    await open()
    await wait("document.activeElement.innerText==='Copy'")
    await capture('chat-selection-menu')
    await choose('Copy')
    await open()
    await choose('Copy path')
    await open()
    await choose('Copy session ID')
    await wait(
      "document.querySelector('[role=alert]')?.innerText.includes('Copied session ID: test-session')",
    )
    await open()
    await choose('Paste')
    await wait('document.activeElement===' + input)
    for (let n = 0; n < 50 && !pasted; n++) await new Promise((resolve) => setTimeout(resolve, 20))
    assert.equal(pasted, true)
    assert.equal(copied.length, 3)
    assert.equal(copied[0], 'Parent response')
    assert.ok(require('node:path').isAbsolute(copied[1]))
    assert.equal(copied[2], 'test-session')
  } finally {
    ipcMain.off('desktop:copy', copy)
    ipcMain.off('desktop:paste', paste)
    for (const [channel, listeners] of intercepted)
      for (const listener of listeners) ipcMain.on(channel, listener)
  }
  const original = await js(input + '.value')
  await draft('앞뒤')
  await js(input + '.setSelectionRange(1,1)')
  await selectReply()
  await open()
  await js('getSelection().removeAllRanges()')
  await choose('Quote in Reply')
  const quoted = '앞\n> Parent response\n\n뒤'
  await wait(input + '.value===' + JSON.stringify(quoted))
  assert.equal(await js(input + '.selectionStart'), quoted.length - 1)
  await selectReply()
  await js(
    `${transcript}.dispatchEvent(new KeyboardEvent('keydown',{key:'Q',ctrlKey:flowmux.platform!=='darwin',metaKey:flowmux.platform==='darwin',shiftKey:true,bubbles:true,cancelable:true}))`,
  )
  await wait(input + '.value===' + JSON.stringify(quoted.slice(0, -1) + '> Parent response\n\n뒤'))
  await wait('document.activeElement===' + input)
  await capture('chat-quoted')
  await draft(original)
  await open()
  await choose('Close Pane')
  await count('dialog.alert', 1)
  await js("document.querySelector('dialog.alert').dispatchEvent(new Event('cancel'))")
  await count('dialog', 0)
  await wait(input + '.value===' + JSON.stringify(original))
  console.log('Transcript menu, selection, clipboard IPC, quote at caret and cancel passed')
}
