// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const { BrowserWindow, shell, ipcMain } = require('electron')
const path = require('node:path')
const fs = require('node:fs')
module.exports = async ({ wc, js, wait, click, count, context, capture }) => {
  const root = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'files-demo')
  const dir = path.join(root, '자료')
  fs.mkdirSync(dir, { recursive: true })
  const nested = path.join(dir, '시작.md')
  fs.writeFileSync(nested, 'First file')
  fs.writeFileSync(path.join(root, 'notes.md'), 'Second file')
  await js('window.flowmux.send(' + JSON.stringify({ op: 'launch', cwd: root }) + ')')
  await count('.workspace', 2)
  await wait("document.querySelector('.workspace.active')?.innerText.includes('files-demo')")
  const press = (keyCode, modifiers = []) => {
    for (const type of ['keyDown', 'keyUp']) wc.sendInputEvent({ type, keyCode, modifiers })
  }
  press('F', ['control', 'alt'])
  await count('.file-row', 2)
  const panel = "document.querySelector('.files-panel')"
  const width = panel + '.offsetWidth'
  const original = await js(width)
  const stage = "document.querySelector('.stage').offsetWidth"
  const before = await js(stage)
  const sidebar = "document.querySelector('aside').offsetWidth"
  const side = await js(sidebar)
  const drag = async (dx) => {
    const { left, top, height } = await js(panel + '.getBoundingClientRect().toJSON()')
    const x = Math.round(left) + 2
    const y = Math.round(top + height / 2)
    const expected = (await js(width)) - dx
    const mouse = (type, x, modifiers = []) =>
      wc.sendInputEvent({ type, x, y, modifiers, button: 'left', clickCount: 1 })
    mouse('mouseMove', x)
    mouse('mouseDown', x)
    mouse('mouseMove', x + dx, ['leftButtonDown'])
    mouse('mouseUp', x + dx)
    await wait(width + ' === ' + expected)
  }
  await drag(-80)
  assert.equal(await js(stage), before - 80)
  await drag(32)
  const saved = await js(width)
  press('F', ['control', 'alt'])
  await count('.file-heading', 0)
  await click('File browser')
  await count('.file-row', 2)
  assert.equal(await js(width), saved)
  await js(`${panel}.querySelector('[role=separator]').focus()`)
  press('Left')
  await wait(width + ' === ' + (saved + 16))
  press('Right')
  await wait(width + ' === ' + saved)
  assert.equal(await js(sidebar), side)
  await js("document.querySelector('aside [role=separator]').focus()")
  press('Right')
  await wait(sidebar + ' === ' + (side + 16))
  assert.equal(await js(width), saved)
  press('Left')
  await wait(sidebar + ' === ' + side)
  const win = BrowserWindow.fromWebContents(wc)
  const size = win.getSize()
  win.setSize(660, 610)
  await wait('innerWidth <= 660')
  await click('Agent sessions')
  await count('.project-panel', 2)
  assert.ok(await js(stage + ' > 0'))
  assert.ok(await js(panel + '.getBoundingClientRect().right <= innerWidth + 1'))
  const narrow = await js(width)
  assert.ok(narrow < saved)
  await drag(16)
  await drag(-16)
  await click('Close Agent sessions')
  win.setSize(...size)
  await wait('innerWidth > 660')
  assert.equal(await js(width), narrow)
  await drag(narrow - original)
  console.log('Ctrl+Alt+F opened Files, drag and arrow keys resized it, and reopening kept the width')
  const row = '.file-row[data-depth="1"]'
  const key = async (key, extras = {}) =>
    js(
      'document.activeElement.dispatchEvent(new KeyboardEvent("keydown",' +
        JSON.stringify({ key, bubbles: true, cancelable: true, ...extras }) +
        '))',
    )
  const menu = "[...document.querySelectorAll('dialog [role=menuitem]')]"
  const choose = async (label) => {
    await js(menu + '.find(x=>x.innerText===' + JSON.stringify(label) + ').click()')
    await count('dialog', 0)
  }
  const cancel = async () => {
    await js(
      "document.querySelector('dialog').dispatchEvent(new Event('cancel',{cancelable:true}))",
    )
    await count('dialog', 0)
  }
  await js(
    "document.querySelector('.file-row').dispatchEvent(new MouseEvent('click',{bubbles:true,detail:1}))",
  )
  await wait("document.activeElement.innerText.trim()==='자료'")
  assert.equal(await js("document.querySelectorAll('.file-row').length"), 2)
  await key('ArrowRight')
  await count('.file-row', 3)
  await key('ArrowDown')
  await wait("document.activeElement.innerText.trim()==='시작.md'")
  await key('ArrowLeft')
  await wait("document.activeElement.innerText.trim()==='자료'")
  await key('ArrowLeft')
  await count('.file-row', 2)
  await key('Enter')
  await count(row, 1)
  await key('ArrowRight')
  await wait("document.activeElement.innerText.trim()==='시작.md'")
  const copy = ipcMain.listeners('desktop:copy')
  const calls = []
  const inspect = (_e, s) => calls.push(['copy', s])
  const { openPath, showItemInFolder } = shell
  for (const listener of copy) ipcMain.off('desktop:copy', listener)
  try {
    ipcMain.on('desktop:copy', inspect)
    shell.openPath = async (file) => {
      calls.push(['external', file])
      return ''
    }
    shell.showItemInFolder = (file) => {
      calls.push(['show', file])
    }
    await key('K', { ctrlKey: true, shiftKey: true })
    await wait("document.querySelector('[role=alert]')?.innerText.includes('시작.md')")
    await key('F2')
    await count('dialog.edit input', 1)
    assert.equal(await js("document.querySelector('dialog input').value"), '시작.md')
    assert.equal(
      await js("document.querySelector('dialog button[type=submit]').innerText"),
      'Rename',
    )
    await js(
      "document.querySelector('dialog input').value='../escape.md';document.querySelector('dialog form').requestSubmit()",
    )
    await count('dialog.edit .warning', 1)
    await count('dialog input[aria-invalid=true]', 1)
    await count('.clipboard-toast', 0)
    await capture('file-rename-error')
    await cancel()
    await wait('document.activeElement===document.querySelector(' + JSON.stringify(row) + ')')
    await key('Delete', { shiftKey: true })
    await count('dialog.alert', 1)
    await wait("document.querySelector('dialog').innerText.includes('Delete permanently?')")
    await cancel()
    assert.equal(fs.readFileSync(nested, 'utf8'), 'First file')
    await context(row)
    await count('dialog.menu', 1)
    await count('.file-row[data-focused]', 1)
    assert.deepEqual(await js(menu + '.map(x=>x.innerText)'), [
      'Open',
      'Open Externally',
      'Show in folder',
    ])
    await capture('file-context')
    await choose('Open Externally')
    await context(row)
    await count('dialog.menu', 1)
    await choose('Show in folder')
    for (let n = 0; calls.length < 3 && n < 80; n++)
      await new Promise((resolve) => setTimeout(resolve, 25))
    assert.deepEqual(calls, [
      ['copy', nested],
      ['external', nested],
      ['show', nested],
    ])
  } finally {
    shell.openPath = openPath
    shell.showItemInFolder = showItemInFolder
    ipcMain.off('desktop:copy', inspect)
    for (const listener of copy) ipcMain.on('desktop:copy', listener)
  }
  await js(
    "document.querySelector('.file-row').dispatchEvent(new MouseEvent('dblclick',{bubbles:true,detail:2}))",
  )
  await count('.file-row', 2)
  await js(
    "document.querySelector('.file-row').dispatchEvent(new MouseEvent('dblclick',{bubbles:true,detail:2}))",
  )
  await count(row, 1)
  await js('document.querySelector(' + JSON.stringify(row) + ').focus()')
  await key('F2')
  await count('dialog.edit input', 1)
  await js(
    "document.querySelector('dialog input').value='문서.md';document.querySelector('dialog form').requestSubmit()",
  )
  await count('dialog', 0)
  await wait("document.querySelector('.file-row[data-depth=\"1\"]')?.innerText.trim()==='문서.md'")
  assert.equal(fs.readFileSync(path.join(dir, '문서.md'), 'utf8'), 'First file')
  await require('./file-selection.cjs')({ js, wait, count, key, capture, root, dir })
  // A file dropped on the right half of a pane opens in an editor split there.
  // Folders cannot be dragged.
  assert.deepEqual(
    await js("[...document.querySelectorAll('.file-row')].map((el) => el.draggable)"),
    [false, true],
  )
  await js(`{
    const dataTransfer = new DataTransfer()
    document.querySelector(${JSON.stringify(row)})
      .dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer }))
    const pane = document.querySelector('.pane')
    const r = pane.getBoundingClientRect()
    pane.dispatchEvent(new DragEvent('drop', {
      bubbles: true, cancelable: true, dataTransfer, clientX: r.right - 4, clientY: r.top + 40,
    }))
  }`)
  await count('.pane', 2)
  await wait("document.querySelectorAll('.pane')[1].querySelector('.tab.is-active')?.innerText.includes('문서.md')")
  await js(
    "window.flowmux.send({op:'close',id:document.querySelectorAll('.pane')[1].querySelector('.tab.is-active').dataset.surface})",
  )
  await count('.pane', 1)
  // An agent changes the shown folders while the user is renaming a file.
  await js(
    'document.querySelector(' + JSON.stringify(row) +
      ").dispatchEvent(new MouseEvent('click',{bubbles:true,detail:1}))",
  )
  await key('F2')
  await count('dialog.edit input', 1)
  await js("document.querySelector('dialog input').value='half typed'")
  for (const folder of [root, dir]) fs.writeFileSync(path.join(folder, 'agent.md'), 'New')
  await count('.file-row', 4)
  assert.equal(await js("document.querySelector('dialog input').value"), 'half typed')
  await cancel()
  await wait("document.querySelector('.file-row[aria-pressed=true]').innerText.trim()==='문서.md'")
  await wait("document.activeElement.innerText.trim()==='문서.md'")
  for (const folder of [root, dir]) fs.unlinkSync(path.join(folder, 'agent.md'))
  await count('.file-row', 2)
  await wait("document.activeElement.innerText.trim()==='문서.md'")
  await count('.file-row[aria-expanded=true]', 1)
  console.log('Files followed outside changes and kept selection, expansion and a rename')
  await context(row)
  await count('dialog.menu', 1)
  await choose('Open')
  await count('iframe.editor', 1)
  await wait(
    "document.querySelector('iframe.editor').contentDocument?.querySelector('.view-lines')?.textContent.replaceAll('\\u00a0', ' ').includes('First file')",
  )
  const folder = "document.querySelector('.file-heading small').title"
  assert.equal(await js(folder), dir)
  await count('.file-row', 1)
  assert.equal(await js("document.querySelector('.file-row').title"), path.join(dir, '문서.md'))
  console.log(
    'Files tree navigation, keyboard actions, cancel, menu ordering, isolated shell calls and editor open passed',
  )
  fs.writeFileSync(path.join(dir, '빠른 열기.txt'), 'Palette target')
  fs.writeFileSync(path.join(root, '.gitignore'), 'ignored.txt\n')
  fs.writeFileSync(path.join(root, 'ignored.txt'), 'Ignored')
  await key('p', {
    ctrlKey: process.platform !== 'darwin',
    metaKey: process.platform === 'darwin',
    shiftKey: true,
  })
  await count('dialog.palette input', 1)
  const search = (text) => js(`{
    const field = document.querySelector('dialog.palette input')
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, ${JSON.stringify(text)})
    field.dispatchEvent(new Event('input', { bubbles: true }))
  }`)
  await search('File:')
  const files = "[...document.querySelectorAll('dialog.palette button')].map(b => b.innerText)"
  await wait(files + ".includes('File: 자료/빠른 열기.txt')")
  assert.ok(!(await js(files)).includes('File: ignored.txt'))
  await search('자료/빠른열기')
  await count('dialog.palette .choices button', 1)
  await key('Enter')
  await count('dialog', 0)
  await wait("document.querySelector('.focused .tab.is-active')?.innerText.includes('빠른 열기.txt')")
  const pane = await js("document.querySelector('.focused[data-pane]').dataset.pane")
  await js('window.flowmux.send(' + JSON.stringify({
    op: 'surface', pane, kind: 'editor', value: path.join(root, '.gitignore'),
  }) + ')')
  await wait(folder + '===' + JSON.stringify(root))
  await wait("document.querySelector('.file-row')?.innerText.trim()==='자료'")
  await js("[...document.querySelectorAll('.focused .tab [role=tab]')].find(t=>t.innerText.includes('문서.md')).click()")
  await wait(folder + '===' + JSON.stringify(dir))
  await count('.file-row', 2)
  await capture('editor-file-browser')
  await click('Add chat')
  await count('dialog input[aria-label="Working directory"]', 1)
  assert.equal(await js("document.querySelector('dialog input[aria-label=\"Working directory\"]').value"), dir)
  await cancel()
  const many = path.join(root, 'many')
  fs.mkdirSync(many)
  for (let i = 0; i < 525; i++) fs.writeFileSync(path.join(many, i + '.txt'), '')
  await js('window.flowmux.send(' + JSON.stringify({ op: 'launch', cwd: many }) + ')')
  await count('.workspace', 3)
  if (!(await js("!!document.querySelector('.file-heading')"))) await click('File browser')
  await count('.more-files', 1)
  await count('.file-row', 500)
  await js("document.querySelectorAll('.file-row')[499].dispatchEvent(new MouseEvent('click',{bubbles:true,detail:1}))")
  await js("document.querySelector('.more-files').click()")
  await count('.file-row', 525)
  await js("document.querySelectorAll('.file-row')[524].dispatchEvent(new MouseEvent('click',{bubbles:true,detail:1,shiftKey:true}))")
  await count('.file-row[aria-pressed=true]', 26)
  fs.writeFileSync(path.join(many, '0.txt'), Buffer.from([1, 0, 2]))
  await js("document.querySelector('.file-row').click()")
  await wait("document.querySelector('dialog h2')?.innerText.includes('Open binary file')")
  await cancel()
  await count('dialog', 0)
  console.log('Palette indexed the local workspace, respected .gitignore and opened a nested file')

  await js("document.querySelector('.file-row').focus()")
  press('C', ['control'])
  const empty = path.join(root, 'empty')
  fs.mkdirSync(empty)
  await js('window.flowmux.send(' + JSON.stringify({ op: 'launch', cwd: empty }) + ')')
  await count('.workspace', 4)
  if (!(await js("!!document.querySelector('.file-heading')"))) await click('File browser')
  await wait(folder + '===' + JSON.stringify(empty))
  const list = "document.querySelector('.project-panel .panel-scroll')"
  const dest = path.join(empty, '0.txt')
  for (const method of ['click', 'Tab']) {
    await count('.file-row', 0)
    if (method === 'click') {
      const [x, y] = await js(`(() => {
        const r = ${list}.getBoundingClientRect()
        return [Math.round(r.x + r.width / 2), Math.round(r.y + r.height / 2)]
      })()`)
      for (const type of ['mouseDown', 'mouseUp'])
        wc.sendInputEvent({ type, x, y, button: 'left', clickCount: 1 })
    } else {
      await js(`document.querySelector('[aria-label="Close File browser"]').focus()`)
      press('Tab')
    }
    await wait('document.activeElement===' + list)
    press('V', ['control'])
    await count('.file-row', 1)
    await count('.file-status', 0)
    assert.equal(await js("document.querySelector('.file-row').title"), dest)
    assert.deepEqual(fs.readdirSync(empty), ['0.txt'])
    assert.deepEqual(fs.readFileSync(dest), Buffer.from([1, 0, 2]))
    if (method === 'click') fs.unlinkSync(dest)
  }
  console.log('Empty Files root accepted paste after a click and keyboard navigation')
}
