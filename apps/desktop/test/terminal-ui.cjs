// SPDX-License-Identifier: GPL-3.0-or-later
// File links, paste, drop, copy, search and SSH output of one terminal.
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { ipcMain, shell } = require('electron')
const { setTimeout: delay } = require('node:timers/promises')

module.exports = async ({ win, js, post, wait, count, state, capture }) => {
  const id = Object.keys(state().pids)[0]
  const mac = process.platform === 'darwin'
  const show = (text) => post({ id, bytes: Buffer.from(text), fixture: 'rows' })
  const sent = []
  let screen
  const record = (_, m) => {
    if (m.op === 'input' && m.id === id) sent.push(m.data)
    if (m.op === 'terminalResult' && m.request === 'terminal-ui') screen = m.text
  }
  // WebGL draws the rows, so ask the renderer for them.
  const shown = async (pattern) => {
    for (let i = 0; i < 100; i++) {
      post({ terminal: { id, request: 'terminal-ui' } })
      await delay(50)
      if (pattern.test(screen)) return
    }
    throw Error('Not on screen: ' + pattern + '\n' + screen)
  }
  const copied = []
  const copy = ipcMain.listeners('desktop:copy')
  const { openPath } = shell
  const lookup = require('../terminal-files.cjs')
  const { terminalFiles } = lookup
  ipcMain.removeAllListeners('desktop:copy').on('desktop:copy', (_, value) => copied.push(value))
  ipcMain.on('desktop:command', record)
  const until = async (check) => {
    for (let i = 0; i < 100 && !check(); i++) await delay(50)
    assert.ok(check(), String(check))
  }
  const input = async (action, expected) => {
    sent.length = 0
    await js(action)
    await until(() => sent.join('').length >= expected.length)
    assert.equal(sent.join(''), expected)
  }
  // Let the first prompt finish before replacing the screen.
  await delay(1500)
  try {
    const dir = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'linked files')
    fs.mkdirSync(dir)
    const long = 'wrapped'.repeat(28) + '.txt'
    fs.mkdirSync(path.join(dir, 'docs'))
    for (const name of ['notes.md', 'main.rs', 'docs/한글.txt', long])
      fs.writeFileSync(path.join(dir, name), '# Linked\n')
    fs.writeFileSync(path.join(dir, 'icon.svg'),
      '<svg xmlns="http://www.w3.org/2000/svg" width="24" height="12"><rect width="24" height="12"/></svg>')
    await js('window.flowmux.send(' + JSON.stringify({ op: 'directory', id, cwd: dir }) + ')')
    const tabs = () => state().spaces[0].root.content.surfaces
    await until(() => tabs()[0].kind.cwd === dir)
    show('\x1b[2J\x1b[Hnotes.md missing.md\r\n--> main.rs:1:2\r\ndocs/한\r\n  글.txt\r\nicon.svg\r\n' + long + '\r\n')
    await shown(/icon.svg/)
    const cell = await js(`(() => {
      const r = document.querySelector('.xterm-screen').getBoundingClientRect()
      return { x: r.x, y: r.y, height: document.querySelector('.xterm-helper-textarea').offsetHeight || 18 }
    })()`)
    const mouse = (type, x, y, modifiers = []) =>
      win.webContents.sendInputEvent({ type, x: Math.round(cell.x + x), y: Math.round(cell.y + (y + 0.5) * cell.height),
        modifiers, button: 'left', clickCount: 1 })
    const hover = async (x, y, rows = 1) => {
      mouse('mouseMove', x, 12)
      await count('.xterm-cursor-pointer', 0)
      mouse('mouseMove', x, y)
      await count('.xterm-cursor-pointer', 1)
      if (y === 2 || y === 3) {
        await count('.terminal-file-underline', 2)
        await wait("[...document.querySelectorAll('.terminal-file-underline')].every(el => el.offsetWidth > 0 && el.offsetWidth < 100)")
      } else if (await js("!!document.querySelector('.xterm-rows')"))
        await wait("document.querySelectorAll('.xterm-rows > div:has(span[style*=underline])').length >= " + rows)
    }
    const press = (x, y, modifiers) => {
      for (const type of ['mouseDown', 'mouseUp']) mouse(type, x, y, modifiers)
    }
    // A slow file check must not decorate a different word on the cached row.
    let release
    const queries = []
    lookup.terminalFiles = async (cwd, names) => {
      queries.push(names)
      if (names.includes('notes.md')) await new Promise(resolve => { release = resolve })
      return terminalFiles(cwd, names)
    }
    mouse('mouseMove', 20, 0)
    await until(() => release)
    mouse('mouseMove', 120, 0)
    await until(() => queries.some(names => names.includes('missing.md')))
    assert.ok(queries.every(names => names.length === 1))
    lookup.terminalFiles = terminalFiles
    release()
    await delay(200)
    await count('.xterm-cursor-pointer', 0)
    mouse('mouseMove', 20, 0)
    await count('.xterm-cursor-pointer', 1)
    await capture('terminal-file-link')
    press(20, 0)
    await delay(300)
    assert.equal(tabs().length, 1)
    const modifier = mac ? 'meta' : 'control'
    const open = async (x, y, name, rows) => {
      await hover(x, y, rows)
      press(x, y, [modifier])
      await until(() => tabs().length === 2)
      const tab = tabs().at(-1)
      assert.equal(tab.kind.session.active_file, path.join(dir, name))
      if (name === 'icon.svg') await wait(`(() => {
        const c = document.querySelector('.image-view canvas')
        return c?.width > 24 && Math.abs(c.width - 2 * c.height) <= 1
      })()`)
      else await wait("document.querySelector('iframe.editor')?.contentDocument?.querySelector('.view-lines')" +
        "?.textContent.includes('Linked')")
      await js('window.flowmux.send(' + JSON.stringify({ op: 'close', id: tab.id }) + ')')
      await until(() => tabs().length === 1)
      await count('.xterm-screen', 1)
    }
    await open(50, 1, 'main.rs')
    await open(20, 0, 'notes.md')
    await open(20, 4, 'icon.svg')
    await open(20, 6, long, 2)
    await hover(20, 2)
    mouse('mouseMove', 180, 2)
    await count('.xterm-cursor-pointer', 0)
    await count('.terminal-file-underline', 0)
    await open(30, 3, 'docs/한글.txt', 2)
    const opened = []
    shell.openPath = async file => {
      opened.push(file)
      return ''
    }
    for (const [x, y, name] of [
      [20, 0, 'notes.md'], [50, 1, 'main.rs'], [20, 2, 'docs/한글.txt'], [20, 4, 'icon.svg'], [20, 5, long],
    ]) {
      const before = opened.length
      await hover(x, y)
      // Keep the pointer still across the delayed WebGL promotion on return.
      if (!before && await js("!!document.querySelector('.xterm-rows')")) {
        await delay(400)
        assert.ok(await js("!!document.querySelector('.xterm-cursor-pointer .xterm-rows')"))
      }
      press(x, y, [modifier, 'shift'])
      await until(() => opened.length === before + 1)
      assert.equal(opened.at(-1), path.join(dir, name))
      assert.equal(tabs().length, 1)
    }
    // Repaint only the continuation while the pointer stays on the first row.
    await hover(20, 2, 2)
    show('\x1b[4;1H  gone.txt')
    await shown(/gone.txt/)
    await count('.xterm-cursor-pointer', 0)
    await count('.terminal-file-underline', 0)
    press(20, 2, [modifier, 'shift'])
    await hover(20, 0)
    fs.unlinkSync(path.join(dir, 'notes.md'))
    press(20, 0, [modifier, 'shift'])
    await delay(200)
    assert.equal(opened.length, 5, 'Recheck the file after hover')
    assert.equal(tabs().length, 1)
    console.log('Underlined file paths open in the editor, image viewer or system app across soft and hard wraps')

    // The shell must not draw the typed text over the rows below.
    await js('window.flowmux.send(' +
      JSON.stringify({ op: 'input', id, data: 'stty -echo; printf qui; echo et; cat >/dev/null\r' }) + ')')
    await shown(/quiet/)
    const field = "document.querySelector('.xterm-helper-textarea')"
    const paste = (type, value) => `{
      const transfer = new DataTransfer()
      transfer.setData(${JSON.stringify(type)}, ${JSON.stringify(value)})
      ${field}.dispatchEvent(new ClipboardEvent('paste', { clipboardData: transfer, bubbles: true, cancelable: true }))
    }`
    const drop = (types) => `{
      const transfer = new DataTransfer()
      for (const [type, value] of ${JSON.stringify(types)}) transfer.setData(type, value)
      for (const type of ['dragover', 'drop'])
        document.querySelector('.screen').dispatchEvent(
          new DragEvent(type, { dataTransfer: transfer, bubbles: true, cancelable: true }))
    }`
    const hostile = 'one\x1b[201~two\x07\x9b201~\tthree'
    const clean = 'one[201~two201~\tthree'
    show('\x1b[?2004l')
    await delay(200)
    await input(paste('text/plain', hostile), clean)
    show('\x1b[?2004h')
    await delay(200)
    await input(paste('text/plain', hostile), '\x1b[200~' + clean + '\x1b[201~')
    await input(drop([['text/plain', hostile]]), '\x1b[200~' + clean + '\x1b[201~')
    sent.length = 0
    await js(drop([['application/x-flowmux-workspace', 'x'], ['text/plain', 'moved']]))
    await delay(200)
    assert.deepEqual(sent, [])
    console.log('Pasted and dropped text cannot leave bracketed paste')

    const key = (name, keyCode, modifiers) =>
      `${field}.dispatchEvent(new KeyboardEvent('keydown', ${JSON.stringify({
        key: name, keyCode, bubbles: true, cancelable: true, ...modifiers })}))`
    await input(key('ArrowLeft', 37, { shiftKey: true }), '\x1b[D')
    await input(key('ArrowRight', 39, { shiftKey: true }), '\x1b[C')

    show('\x1b[?2004l\x1b[2J\x1b[Hcopytest')
    await shown(/copytest/)
    await js(`(() => {
      const screen = document.querySelector('.xterm-screen')
      const r = screen.getBoundingClientRect()
      for (const detail of [1, 2])
        for (const type of ['mousedown', 'mouseup'])
          screen.dispatchEvent(new MouseEvent(type, { detail, bubbles: true, cancelable: true, button: 0,
            buttons: type === 'mousedown' ? 1 : 0, clientX: r.left + 4, clientY: r.top + 6 }))
    })()`)
    show('\x1b[Hreplaced')
    await shown(/replaced/)
    await js(key('c', 67, mac ? { metaKey: true } : { ctrlKey: true, shiftKey: true }))
    await until(() => copied.length === 1)
    assert.equal(await js(`(() => {
      const transfer = new DataTransfer()
      ${field}.dispatchEvent(new ClipboardEvent('copy', { clipboardData: transfer, bubbles: true, cancelable: true }))
      return transfer.getData('text/plain')
    })()`), 'copytest')
    assert.deepEqual(copied, ['copytest'])
    console.log('Copy keeps the selected text after a repaint, and Shift+arrows move the cursor')

    const find = () => js(
      "document.dispatchEvent(new KeyboardEvent('keydown',{key:'f',ctrlKey:true,shiftKey:true,bubbles:true}))")
    await find()
    await count('.find-bar', 1)
    await js(`{
      const field = document.querySelector('.find-bar input')
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, 'replaced')
      field.dispatchEvent(new Event('input', { bubbles: true }))
    }`)
    await js("document.querySelector('.find-bar [title=\"Match case\"]').click()")
    await js("document.querySelector('.find-bar [aria-label=\"Close search (Esc)\"]').click()")
    await count('.find-bar', 0)
    await find()
    await count('.find-bar', 1)
    assert.deepEqual(await js(`(() => {
      const field = document.querySelector('.find-bar input')
      return [field.value, field.selectionStart, field.selectionEnd,
        document.querySelector('.find-bar [title="Match case"]').getAttribute('aria-pressed')]
    })()`), ['replaced', 0, 8, 'true'])
    await js("document.querySelector('.find-bar [aria-label=\"Close search (Esc)\"]').click()")
    console.log('The find bar keeps the last search of its terminal')

    // Split both UTF-8 and SGR sequences across the host's 16 KiB reads.
    const burst = Buffer.from(Array.from({ length: 5000 }, (_, i) =>
      '\x1b[32m' + i + ' 개발 한글 빌드 작업 한글test\x1b[0m\r\n').join(''))
    for (let i = 0; i < burst.length; i += 16384)
      post({ id, bytes: burst.subarray(i, i + 16384), fixture: 'rows' })
    await shown(/4998 개발 한글 빌드 작업 한글test\s+4999 개발 한글 빌드 작업 한글test/)
    assert.ok(!screen.includes('\ufffd'))
    console.log('Kept Korean text and row order across 5,000 colored lines')

    // Only the renderer sees these layouts. The host keeps its local shell.
    show('\x1b[2J\x1b[Hbefore the connection was lost\r\n')
    await shown(/before the connection/)
    const layout = (pid) => {
      const next = structuredClone(state())
      next.ssh = { [id]: { host: 'devbox' } }
      if (pid) next.pids[id] = pid
      else delete next.pids[id]
      win.webContents.send('desktop:event', next)
    }
    layout()
    await wait("document.body.innerText.includes('SSH disconnected · devbox')")
    layout(99999)
    await wait("!document.body.innerText.includes('SSH disconnected · devbox')")
    show('new login')
    await shown(/before the connection was lost[^]*new login/)
    win.webContents.send('desktop:event', state())
    console.log('A reconnected SSH tab keeps its earlier output')
  } finally {
    lookup.terminalFiles = terminalFiles
    shell.openPath = openPath
    ipcMain.off('desktop:command', record)
    ipcMain.removeAllListeners('desktop:copy')
    for (const listener of copy) ipcMain.on('desktop:copy', listener)
  }
}
