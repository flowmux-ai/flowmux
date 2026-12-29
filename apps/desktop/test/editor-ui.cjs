// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async ({ win, root, js, wait, capture, snippet, unsaved, reopen, cliClose }) => {
  const frame = "document.querySelector('iframe.editor:not(.markdown):not([hidden])')?.contentDocument"
  const inside = (s) => js('((d)=>{' + s + '})(' + frame + ')')
  const until = (s) => wait('((d)=>!!d&&(' + s + '))(' + frame + ')')
  const press = (keyCode, shift = false, ctrl = true) => {
    const modifiers = [
      ...(ctrl ? [process.platform === 'darwin' ? 'meta' : 'control'] : []),
      ...(shift ? ['shift'] : []),
    ]
    for (const type of ['keyDown', 'keyUp'])
      win.webContents.sendInputEvent({ type, keyCode, modifiers })
  }
  const focus = async () => {
    win.webContents.focus()
    await inside(
      "const target=d.querySelector('.native-edit-context')||d.querySelector('.monaco-editor textarea');target.focus()",
    )
    await delay(100)
  }
  if (snippet) {
    await until("d.querySelector('.view-lines')?.textContent.includes('Saved')")
    await focus()
    press('A')
    await until("d.querySelector('.selected-text')?.offsetWidth > 0")
    const point = await inside(`
       const box=d.defaultView.frameElement.getBoundingClientRect()
       const row=d.querySelector('.view-line span span').getBoundingClientRect()
       return {x:Math.round(box.left+row.left+3),y:Math.round(box.top+row.top+row.height/2)}
    `)
    const nativeMenu = require('../context-menu.cjs').last()
    for (const type of ['mouseDown', 'mouseUp'])
      win.webContents.sendInputEvent({ type, button: 'right', clickCount: 1, ...point })
    const labels =
      "Array.from(d.querySelector('.shadow-root-host')?.shadowRoot?.querySelectorAll('.action-label')||[])"
    await until(labels + ".some(e=>e.textContent==='Add to Chat')")
    await delay(330)
    // Monaco's own menu replaces the native edit menu.
    assert.equal(require('../context-menu.cjs').last(), nativeMenu)
    await capture('editor-menu')
    const item = await inside(
      'const row=' +
        labels +
        ".find(e=>e.textContent==='Add to Chat').getBoundingClientRect();const frame=d.defaultView.frameElement.getBoundingClientRect();return {x:Math.round(frame.x+row.x+row.width/2),y:Math.round(frame.y+row.y+row.height/2)}",
    )
    for (const type of ['mouseMove', 'mouseDown', 'mouseUp'])
      win.webContents.sendInputEvent({ type, button: 'left', clickCount: 1, ...item })
    await wait("document.querySelector('.compose textarea')?.value.includes('hello.md:1')")
    await wait("document.activeElement===document.querySelector('.compose textarea')")
    const block = 'Before\n' + '`' + path.join(root, 'hello.md') + ':1`\n```\n# Saved\n```\n'
    assert.equal(await js("document.querySelector('.compose textarea').value"), block + 'After')
    assert.equal(await js('document.activeElement.selectionStart'), block.length)
    assert.equal(await js("document.querySelectorAll('.question').length"), 0)
    await capture('editor-snippet')
    return
  }
  const replace = async (value) => {
    await focus()
    press('A')
    await delay(90)
    await inside(
      "const transfer=new DataTransfer();transfer.setData('text/plain'," +
        JSON.stringify(value) +
        ");d.activeElement.dispatchEvent(new ClipboardEvent('paste',{bubbles:true,cancelable:true,clipboardData:transfer}))",
    )
    await until(
      "d.querySelector('.view-lines')?.textContent.includes(" +
        JSON.stringify(value.split(' ').at(-1)) +
        ')',
    )
  }
  const disk = async (file, expected) => {
    const name = path.join(root, file)
    for (
      let i = 0;
      i < 90 && (!fs.existsSync(name) || fs.readFileSync(name, 'utf8') !== expected);
      i++
    )
      await delay(60)
    assert.equal(fs.readFileSync(name, 'utf8'), expected)
  }
  const search = async (query, workspace) => {
    await focus()
    press(workspace ? 'F' : 'P', workspace)
    await until("d.querySelector('#search-dialog')?.open")
    await inside(
      "const field=d.querySelector('#search-query');field.value=" +
        JSON.stringify(query) +
        ";field.dispatchEvent(new Event('input',{bubbles:true}))",
    )
    await until(
      "d.querySelectorAll('.search-result').length===1&&d.querySelector('#search-status').innerText.indexOf('Searching')<0",
    )
  }
  if (unsaved || reopen) {
    await until("d.querySelector('.view-lines')?.textContent.includes('Saved')")
    if (reopen) {
      await until("d.querySelector('#recovery-dialog')?.open")
      await capture('editor-recovery')
      await inside("d.querySelector('#recovery-dialog-restore').click()")
      await until("d.querySelector('.view-lines')?.textContent.includes('Restored')")
    } else {
      await replace('# Restored')
      const toggle = () => js("document.querySelector('.md-actions button:not(.tool)').click()")
      await toggle()
      await wait("!!document.querySelector('iframe.markdown')")
      fs.writeFileSync(path.join(root, 'hello.md'), '# External')
      await js(`document.querySelector('[aria-label="Refresh document"]').click()`)
      await wait("document.querySelector('.md-actions')?.innerText.includes('changed on disk')")
      await toggle()
      await until("!d.querySelector('#conflict-banner').hidden")
      await until("d.querySelector('.view-lines')?.textContent.includes('Restored')")
      await disk('hello.md', '# External')
      fs.writeFileSync(path.join(root, 'hello.md'), '# Saved')
      await js(`document.querySelector('[aria-label="Refresh document"]').click()`)
      await until("d.querySelector('#conflict-banner').hidden")
    }
    const close = () =>
      js('document.querySelector(\'.tab.is-active [aria-label="Close tab"]\').click()')
    if (cliClose && !reopen) {
      const rejected = assert.rejects(cliClose(), /cancel/i)
      await wait(
        "document.querySelector('dialog.alert')?.innerText.includes('Save changes before closing?')",
      )
      await js(
        "document.querySelector('dialog.alert').dispatchEvent(new Event('cancel',{cancelable:true}))",
      )
      await rejected
      await wait("!document.querySelector('dialog.alert')")
      await until("d.querySelector('.view-lines')?.textContent.includes('Restored')")
      assert.ok(!fs.readFileSync(path.join(root, 'hello.md'), 'utf8').includes('# Restored'))
      console.log('CLI close cancellation kept the dirty editor and the original file')
    }
    const closing =
      cliClose && reopen
        ? cliClose().then(
            () => null,
            (e) => e,
          )
        : null
    if (!closing) await close()
    await wait(
      "document.querySelector('dialog.alert')?.innerText.includes('Save changes before closing?')",
    )
    assert.ok(await js("document.querySelector('dialog.alert p').innerText.includes('hello.md')"))
    assert.equal(await js('document.activeElement.innerText'), 'Save')
    if (reopen) {
      await js("document.querySelector('dialog.alert button[type=submit]').click()")
      if (closing) assert.ifError(await closing)
      await disk('hello.md', '# Restored')
      await wait("document.querySelectorAll('.tab').length===3")
      console.log('Recovered without overwriting the original file and saved on close')
    } else {
      await capture('editor-close')
      await js("document.querySelector('dialog.alert button').click()")
      await wait("!document.querySelector('dialog.alert')")
      await until("d.querySelector('.view-lines')?.textContent.includes('Restored')")
      await disk('hello.md', '# Saved')
    }
    return
  }
  await replace('# Saved')
  press('S')
  await disk('hello.md', '# Saved')
  if (process.env.FLOWMUX_MIXED_BENCH) return
  fs.mkdirSync(path.join(root, 'src'))
  const sample = path.join(root, 'src', 'notes.txt')
  fs.writeFileSync(sample, 'First line\nFlowmux 검색 결과\nThird line\n')
  await search('검색 결과', true)
  await until("d.querySelector('.search-result mark')?.textContent==='검색 결과'")
  await require('./hover.cjs')(win.webContents, js, wait, '#search-dialog-close', 'Close search (Esc)', frame)
  await capture('editor-search')
  await inside("d.querySelector('.search-result').click()")
  await until("d.querySelector('.view-lines')?.textContent.includes('Third')")
  // Use Monaco's real find widget. Only the in-memory buffer should change,
  // and workspace search must see the replacement without a manual save.
  await focus()
  press('H')
  await until("d.querySelector('.find-widget.visible .replace-part textarea')")
  for (const [part, text] of [
    ['find', '검색 결과'],
    ['replace', '교체 완료'],
  ]) {
    await inside(
      "const input=d.querySelector('.find-widget ." +
        part +
        "-part textarea');input.value=" +
        JSON.stringify(text) +
        ";input.dispatchEvent(new Event('input',{bubbles:true}))",
    )
  }
  await until("d.querySelector('.find-widget .matchesCount')?.textContent.includes('1 of 1')")
  await inside("d.querySelector('.find-widget .codicon-find-replace-all').click()")
  await until("d.querySelector('.view-lines')?.textContent.includes('교체')")
  await capture('editor-replace')
  press('Escape', false, false)
  await until("!d.querySelector('.find-widget.visible')")
  await search('교체 완료', true)
  await until("d.querySelector('.search-result mark')?.textContent==='교체 완료'")
  await inside("d.querySelector('.search-result').click()")
  await focus()
  press('Z')
  await until("d.querySelector('.view-lines')?.textContent.includes('검색')")
  assert.equal(fs.readFileSync(sample, 'utf8'), 'First line\nFlowmux 검색 결과\nThird line\n')
  console.log('Monaco Replace All, dirty-buffer search and undo preserved the original file')
  await replace('Unsaved revision')
  await delay(300)
  fs.writeFileSync(sample, 'External revision')
  await js(`document.querySelector('[aria-label="Refresh document"]').click()`)
  await until("!d.querySelector('#conflict-banner').hidden")
  await until("d.querySelector('.view-lines')?.textContent.includes('Unsaved')")
  await inside("d.querySelector('#conflict-compare').click()")
  await until(
    "!d.querySelector('#conflict-close-diff').hidden && d.querySelector('#diff-editor').textContent.includes('External')",
  )
  await capture('editor-compare')
  await inside(
    "d.querySelector('#conflict-close-diff').click();d.querySelector('#conflict-save-as').click()",
  )
  await until("d.querySelector('#save-as-dialog').open")
  await inside("d.querySelector('#save-as-path').value='src/draft.txt'")
  await capture('editor-save-as')
  await inside("d.querySelector('#save-as-submit').click()")
  await disk('src/draft.txt', 'Unsaved revision')
  assert.equal(fs.readFileSync(sample, 'utf8'), 'External revision')
  await search('hello.md', false)
  await until("d.querySelector('.search-result')?.textContent==='hello.md'")
  await capture('editor-quick')
  await inside("d.querySelector('.search-result').click()")
  await until("d.querySelector('.view-lines')?.textContent.includes('Saved')")
  // A window shortcut Monaco does not handle still works with the editor focused.
  await focus()
  for (const type of ['keyDown', 'keyUp'])
    win.webContents.sendInputEvent({ type, keyCode: 'K', modifiers: ['control', 'alt'] })
  await wait("!!document.querySelector('.overview')")
  await wait("document.querySelector('.overview .mini-pane pre')?.innerText.length > 0")
  await js("document.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true}))")
  await wait("!document.querySelector('.overview')")
  console.log('Monaco save, workspace search, disk comparison, Save As and Quick Open passed')
}
