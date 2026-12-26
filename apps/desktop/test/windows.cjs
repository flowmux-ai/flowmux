// SPDX-License-Identifier: GPL-3.0-or-later
const { BrowserWindow } = require('electron')
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
const windows = () => BrowserWindow.getAllWindows()
const evalIn = (win, expr) => win.webContents.executeJavaScript(expr)
async function until(check) {
  for (let i = 0; i < 140; i++) {
    if (await check()) return
    await delay(50)
  }
  throw Error('Timeout: ' + check)
}
async function detach(win, paths) {
  const main = (s) => evalIn(win, s)
  const drag = async (x, y) =>
    main(
      '(' +
        ((x, y) => {
          const tab = document.querySelector('.focused .tab.is-active')
          const dataTransfer = new DataTransfer()
          window.keptTerm = document.querySelector('.focused .xterm')
          tab.dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer }))
          tab.dispatchEvent(
            new DragEvent('dragend', { clientX: x, clientY: y, bubbles: true, dataTransfer }),
          )
          return tab.dataset.surface
        }).toString() +
        ')(' +
        x +
        ',' +
        y +
        ')',
    )
  const child = () => windows().find((x) => x !== win)
  const other = (s) => evalIn(child(), s)
  const snapshot = Array.from(paths.keys()).sort()
  // A canceled internal drop must leave the window tree unchanged.
  await drag(50, 50)
  assert.equal(windows().length, 1)
  const id = await drag(-90, 82)
  await until(() => child())
  await until(() => other('document.querySelector(".xterm")!==null'))
  assert.equal(await other("document.querySelector('.tab.is-active').dataset.surface"), id)
  assert.equal(await other("document.querySelector('aside').offsetWidth"), process.platform === 'darwin' ? 280 : 260)
  assert.deepEqual(Array.from(paths.keys()).sort(), snapshot)
  async function restore(capture) {
    await other(
      'document.querySelector(".tab").dispatchEvent(new MouseEvent("contextmenu",{bubbles:true,clientX:330,clientY:51}))',
    )
    await until(() =>
      other('document.querySelector("dialog")?.innerText.includes("Move to main window")'),
    )
    await capture?.('detached-tab', child().webContents)
    await other(
      "Array.from(document.querySelectorAll('dialog button')).find(x=>x.innerText==='Move to main window').click()",
    )
    await until(() => windows().length === 1)
    await until(() =>
      main(
        "document.querySelector('.focused .tab.is-active')?.dataset.surface===" +
          JSON.stringify(id),
      ),
    )
    assert.ok(await main('window.keptTerm===document.querySelector(".focused .xterm")'))
    assert.deepEqual(Array.from(paths.keys()).sort(), snapshot)
  }
  return { main, other, child, snapshot, id, restore }
}
module.exports = async (win, paths, post, capture, onlyTab = false) => {
  const { main, other, child, snapshot, id, restore } = await detach(win, paths)
  const key = (win, k) =>
    evalIn(
      win,
      'document.dispatchEvent(new KeyboardEvent("keydown",{key:' +
        JSON.stringify(k) +
        `,ctrlKey:${process.platform !== 'darwin'},metaKey:${process.platform === 'darwin'},shiftKey:true,bubbles:true}))`,
    )
  const drop = (target, surface) =>
    target(`{
       const dataTransfer=new DataTransfer()
       dataTransfer.setData('application/x-flowmux-tab',${JSON.stringify(surface)})
       document.querySelector('.empty-workspaces').dispatchEvent(new DragEvent('drop',{dataTransfer,bubbles:true,cancelable:true}))
     }`)
  if (onlyTab) {
    await until(() => main('!!document.querySelector(".empty-workspaces")'))
    await capture('empty-main')
    await drop(main, id)
    await until(() => windows().length === 1)
    await until(() => main('window.keptTerm===document.querySelector(".focused .xterm")'))
    assert.deepEqual(Array.from(paths.keys()), snapshot)
    console.log('Final tab detach and drop back onto empty main window passed')
    return
  }
  await require('./hover.cjs')(child().webContents, other, (expr) => until(() => other(expr)),
    'button[aria-label="Options"]', 'Options')
  // Route the OS click to the current owner. The hidden test must never
  // focus a real desktop window, so inspect the actual IPC before show().
  const { ipcMain } = require('electron')
  const shown = []
  const record = (_, m) => {
    if (m.op === 'showWindow') shown.push(m.workspace)
  }
  const owner = await other("window.name.slice('flowmux-workspace-'.length)")
  assert.ok(owner)
  ipcMain.on('desktop:command', record)
  try {
    post({ notificationClick: id })
    await until(() => shown.includes(owner))
    assert.ok(!shown.includes(null))
  } finally {
    ipcMain.off('desktop:command', record)
  }
  // A ConPTY resize can repaint its whole screen over renderer-only
  // fixture bytes. Put the marker in the actual PTY before checking paint.
  if (process.platform === 'win32') {
    const command = {
      op: 'input',
      id,
      data: "Write-Output ('Flowmux detached terminal 62'+'831')\r",
    }
    await main('window.flowmux.send(' + JSON.stringify(command) + ')')
  } else {
    post({
      id,
      bytes: Buffer.from('\r\n'.repeat(10) + 'Flowmux detached terminal 62831\r\n'),
      fixture: 'rows',
    })
  }
  await until(() => other("document.querySelector('.xterm-rows')?.textContent.includes('62831')"))
  const echo =
    process.platform === 'win32'
      ? "Write-Output ('flow'+'muxDetachedOK')\r"
      : "printf 'flow%s\\n' muxDetachedOK"
  await other(
    '(' +
      ((command) => {
        const data = new DataTransfer()
        data.setData('text/plain', command)
        document
          .querySelector('.xterm-helper-textarea')
          .dispatchEvent(
            new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }),
          )
      }).toString() +
      ')(' +
      JSON.stringify(echo) +
      ')',
  )
  if (process.platform !== 'win32') {
    await other(`{
      const input=document.querySelector('.xterm-helper-textarea')
      input.focus()
      for(const type of ['keydown','keyup'])input.dispatchEvent(new KeyboardEvent(type,{key:'Enter',code:'Enter',keyCode:13,which:13,bubbles:true,cancelable:true}))
    }`)
  }
  await until(() =>
    other("document.querySelector('.xterm-rows')?.textContent.includes('flowmuxDetachedOK')"),
  )
  // Open file browsers share one clipboard, whichever window copied last.
  const files = 'document.querySelector(\'[aria-label="File browser"]\').click()'
  const cut = "document.querySelectorAll('.file-row[data-cut]').length"
  for (const view of [main, other]) {
    await view(files)
    await until(() => view("!!document.querySelector('.file-row')"))
  }
  const press = (k) => other(`document.querySelector('.file-row').dispatchEvent(
    new KeyboardEvent('keydown',{key:'${k}',ctrlKey:true,bubbles:true,cancelable:true}))`)
  await press('x')
  await until(async () => (await other(cut)) === 1 && (await main(cut)) === 1)
  await press('c')
  await until(async () => (await other(cut)) === 0 && (await main(cut)) === 0)
  for (const view of [main, other]) {
    await view(files)
    await until(() => view("!document.querySelector('.file-row')"))
  }
  console.log('Files cut in one window were ready to paste in the other')
  await key(child(), 'p')
  await until(() => other('!!document.querySelector("dialog.palette")'))
  assert.equal(await main('document.querySelectorAll("dialog").length'), 0)
  await other('document.querySelector("dialog").dispatchEvent(new Event("cancel"))')
  child().close()
  await until(() =>
    other('document.querySelector("dialog.alert")?.innerText.includes("Close window?")'),
  )
  assert.equal(await other('document.querySelectorAll("dialog .keep").length'), 0)
  await other('document.querySelector("dialog .actions button").click()')
  await until(() => other('!document.querySelector("dialog")'))
  await restore(capture)
  await main('document.querySelector(\'button[aria-label="Search all terminals"]\').click()')
  await until(() => main('!!document.querySelector("dialog.output input")'))
  await main(`{
    const input=document.querySelector('dialog.output input')
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,'flowmuxDetachedOK')
    input.dispatchEvent(new Event('input',{bubbles:true}))
  }`)
  await until(() =>
    main("document.querySelector('.output-list button')?.innerText.includes('flowmuxDetachedOK')"),
  )
  await main("document.querySelector('dialog.output').dispatchEvent(new Event('cancel'))")
  await key(win, 'n')
  await until(() => child())
  await until(() => other('!!document.querySelector(".xterm")'))
  assert.equal(paths.size, snapshot.length + 1)
  await other('document.querySelector(\'button[aria-label="New workspace"]\').click()')
  await until(() => other("document.querySelectorAll('.workspace').length===2"))
  assert.equal(paths.size, snapshot.length + 2)
  const closeAll = async () => {
    await other(`document.querySelector('.workspace').dispatchEvent(
      new MouseEvent('contextmenu', {button:2,bubbles:true,clientX:95,clientY:78}))`)
    await until(() => other('!!document.querySelector("dialog.menu")'))
    await other(`[...document.querySelectorAll('[role=menuitem]')]
      .find(x=>x.innerText.trim()==='Close all workspaces').click()`)
    await until(() => other('!!document.querySelector("dialog.alert")'))
    await other('document.querySelector(".danger").click()')
    await until(() => other('!!document.querySelector(".empty-workspaces")'))
    assert.deepEqual(Array.from(paths.keys()).sort(), snapshot)
  }
  await closeAll()
  await capture('empty-child', child().webContents)
  await main('document.querySelector(\'.focused button[aria-label="Add tab"]\').click()')
  await until(() => paths.size === snapshot.length + 1)
  const moved = Array.from(paths.keys()).find((id) => !snapshot.includes(id))
  assert.ok(moved)
  await drop(other, moved)
  await until(() =>
    other(`document.querySelector('.tab.is-active')?.dataset.surface===${JSON.stringify(moved)}`),
  )
  await capture('dropped-tab', child().webContents)
  await closeAll()
  await other('document.querySelector(\'button[aria-label="New workspace"]\').click()')
  await until(() => other('!!document.querySelector(".xterm")'))
  await closeAll()
  await other(`document.querySelector('[aria-label="Workspace creation options"]').click()`)
  await until(() => other('!!document.querySelector("dialog.menu")'))
  await other(`[...document.querySelectorAll('[role=menuitem]')]
    .find(x=>x.innerText.trim()==='New Agent…').click()`)
  await until(() => other("document.querySelector('dialog p')?.innerText.includes('in a new workspace')"))
  await other("[...document.querySelectorAll('dialog button')].find(b=>b.innerText==='Chat').click()")
  await until(() => other("!!document.querySelector('#chat-effort option[value=low]')"))
  await other(`{const s=document.querySelector('#chat-effort')
    s.value='low'
    s.dispatchEvent(new Event('change',{bubbles:true}))}`)
  await until(() => other("document.querySelector('dialog button.ok')?.disabled===false"))
  await other("document.querySelector('dialog button.ok').click()")
  await until(() => other("!!document.querySelector('.focused .compose textarea')"))
  await capture('new-chat-child', child().webContents)
  await closeAll()
  child().close()
  await until(() => windows().length === 1)
  await key(win, 'n')
  await until(() => child())
  await until(() => other('!!document.querySelector(".xterm")'))
  await other('document.querySelector(\'button[aria-label="New workspace"]\').click()')
  await until(() => other("document.querySelectorAll('.workspace').length===2"))
  child().close()
  await until(() => other('!!document.querySelector("dialog.alert")'))
  await other('document.querySelector(".danger").click()')
  await until(() => windows().length === 1)
  assert.deepEqual(Array.from(paths.keys()).sort(), snapshot)
  console.log(
    'Detached terminal, child keyboard, cancel, return, independent window and scoped close passed',
  )
}
module.exports.detach = detach
