// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
const { BrowserWindow, ipcMain } = require('electron')
const { parse, label } = require('../accelerators.cjs')

module.exports = async ({ wc, js, wait, count, click, post, paths, button }) => {
  const remap = process.env.FLOWMUX_TEST_SHORTCUTS === 'remap'
  await count('.xterm-screen', 1)
  await click('Options')
  await button('Keybindings')
  await count('.key-list', 1)
  const bindings =
    await js(`Object.fromEntries(Array.from(document.querySelectorAll('.key-list [data-action]'),
    row=>[row.dataset.action,row.querySelector('span').innerText]))`)
  if (remap) {
    for (const [i, id] of Object.keys(bindings).entries()) {
      const key = (i < 20 ? '<Ctrl><Shift><Alt>' : '<Ctrl><Alt>') + 'F' + (1 + (i % 20))
      if (process.env.FLOWMUX_TEST_REOPEN) {
        assert.equal(bindings[id], key, id)
        continue
      }
      await js(`document.querySelector('[data-action="${id}"] button').click()`)
      await count('.option-modal input', 1)
      await js(`{
        const el = document.querySelector('.option-modal input')
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(el,'${key}')
        el.dispatchEvent(new Event('input',{bubbles:true}))
      }`)
      await button('OK')
      await count('.option-modal', 0)
    }
  }
  await button('Close')
  await count('dialog', 0)
  if (remap && !process.env.FLOWMUX_TEST_REOPEN) return
  const hover = require('./hover.cjs')
  for (const [name, id] of [['New workspace', 'new-workspace'], ['Add chat', 'new-chat-surface']]) {
    const key = label(parse(bindings[id]), process.platform === 'darwin')
    await hover(wc, js, wait, 'button[aria-label="' + name + '"]', name + ' (' + key + ')')
  }
  const prefix = process.platform === 'darwin' ? '<Meta>' : '<Ctrl><Shift>'
  bindings.copy = prefix + 'c'
  bindings.paste = prefix + 'v'
  const tested = new Set()
  function press(id) {
    assert.ok(id === 'Escape' || bindings[id], id)
    const { key, mods } = parse(id === 'Escape' ? id : bindings[id])
    const keyCode = key.length === 1 ? key.toUpperCase() : key.replace(/^Arrow/, '')
    const modifiers = mods.map((m) =>
      m.toLowerCase().replace('meta', 'command').replace('ctrl', 'control'),
    )
    for (const type of ['keyDown', 'keyUp']) wc.sendInputEvent({ type, keyCode, modifiers })
  }
  async function check(id, effect) {
    press(id)
    if (typeof effect === 'string') await wait(effect)
    else {
      for (let i = 0; i < 150 && !effect(); i++) await delay(40)
      assert.ok(effect(), id)
    }
    tested.add(id)
  }
  const visible = (selector) => `!!document.querySelector(${JSON.stringify(selector)})`
  const toggle = async (id, selector) => {
    await check(id, visible(selector))
    await check(id, '!' + visible(selector))
  }

  // Don't access the system clipboard.
  let copied, pasted
  const copy = ipcMain.listeners('desktop:copy')
  const paste = ipcMain.listeners('desktop:paste')
  ipcMain.removeAllListeners('desktop:copy').on('desktop:copy', (_, text) => {
    copied = text
  })
  ipcMain.removeAllListeners('desktop:paste').on('desktop:paste', () => {
    pasted = true
  })
  try {
    const id = paths.keys().next().value
    // The shell's first prompt must not follow the text to copy.
    await delay(1000)
    post({ id, bytes: Buffer.from('\x1b[2J\x1b[Hcopytest'), fixture: 'last' })
    await wait('document.documentElement.dataset.rows !== undefined')
    await js(`{
      const screen = document.querySelector('.xterm-screen')
      const r = screen.getBoundingClientRect()
      for (const detail of [1,2])
        for (const type of ['mousedown','mouseup'])
          screen.dispatchEvent(new MouseEvent(type, {
            detail, bubbles:true, cancelable:true, buttons: type==='mousedown'?1:0,
            clientX:r.left+4, clientY:r.top+6
          }))
      document.querySelector('.xterm-helper-textarea').focus()
    }`)
    await check('copy', () => copied === 'copytest')
    await check('paste', () => pasted)
    await check('copy-pane-path', () => copied === process.env.FLOWMUX_DESKTOP_CWD)
  } finally {
    for (const [channel, listeners] of Object.entries({ copy, paste })) {
      ipcMain.removeAllListeners('desktop:' + channel)
      for (const listener of listeners) ipcMain.on('desktop:' + channel, listener)
    }
  }
  for (const [id, title] of Object.entries({
    'command-palette': 'Command Palette',
    'new-chat-surface': 'Add Chat',
    'rename-active-workspace': 'Rename workspace',
    'quit-app': 'Quit Flowmux?',
    'close-surface': 'Close workspace?',
  })) {
    await check(id, `document.querySelector('dialog h2')?.innerText===${JSON.stringify(title)}`)
    press('Escape')
    await count('dialog', 0)
  }
  for (const [id, selector] of [
    ['terminal-search', '.find-bar'],
    ['search-all-terminals', 'dialog.output'],
  ]) {
    await check(id, visible(selector))
    press('Escape')
    await count(selector, 0)
  }
  await toggle('toggle-usage-popover', '.usage-popover')
  await toggle('toggle-agent-office', '.office-map')
  await toggle('toggle-workspace-overview', '.overview')
  await toggle('toggle-session-flow', '.flow-strip')
  await toggle('toggle-worktree-panel', '[aria-label="Close Worktrees"]')
  await toggle('toggle-file-browser', '.project-panel .file-heading')
  await toggle('toggle-session-panel', '.session-panel')
  await toggle('open-diff-review', '.review')
  const tab = "document.querySelector('.focused .tab.is-active').dataset.surface"
  const first = await js(tab)
  await check('new-surface', `document.querySelectorAll('.tab').length===2 && ${tab}!=='${first}'`)
  const second = await js(tab)
  await check('prev-surface', `${tab}==='${first}'`)
  await check('next-surface', `${tab}==='${second}'`)
  const pane = "document.querySelector('.focused[data-pane]').dataset.pane"
  const left = await js(pane)
  await check('split-right', `${pane}!=='${left}'`)
  const right = await js(pane)
  await check('focus-left', `${pane}==='${left}'`)
  await check('focus-right', `${pane}==='${right}'`)
  await check('split-down', `${pane}!=='${right}'`)
  const down = await js(pane)
  await check('focus-up', `${pane}==='${right}'`)
  await check('focus-down', `${pane}==='${down}'`)
  await toggle('toggle-pane-zoom', '[aria-label^="Restore pane"]')
  // Moving focus leaves the zoom. Files is the last stop on the right.
  await check('toggle-pane-zoom', visible('[aria-label^="Restore pane"]'))
  await check('focus-up', `${pane}==='${right}' && !${visible('[aria-label^="Restore pane"]')}`)
  await check('toggle-file-browser', visible('.project-panel .file-row'))
  const inFiles = "!!document.activeElement.closest('.project-panel')"
  if (!(await js(inFiles))) await check('focus-right', inFiles)
  await check('focus-left', `!${inFiles} && ${pane}==='${right}'`)
  await check('toggle-file-browser', '!' + visible('.project-panel'))
  for (let i = 2; i <= 8; i++)
    await check('new-workspace', `document.querySelectorAll('.workspace').length===${i}`)
  const active = (i) =>
    `document.querySelectorAll('.workspace')[${i - 1}].classList.contains('active')`
  for (let i = 1; i <= 8; i++) await check('workspace-' + i, active(i))
  await check('next-workspace', active(1))
  await check('prev-workspace', active(8))
  await check('new-browser-surface', visible('.web-pane'))
  await check('open-tig', "document.querySelectorAll('.tab').length===3 && !!document.querySelector('.xterm')")
  await check('new-window', () => BrowserWindow.getAllWindows().length === 2)
  const child = BrowserWindow.getAllWindows().find((w) => w.webContents !== wc)
  for (let i = 0; i < 150; i++) {
    if (
      await child.webContents.executeJavaScript(
        '!!document.querySelector(".workspace.active .ws-path")',
      )
    )
      break
    await delay(40)
  }
  assert.equal(
    await child.webContents.executeJavaScript("document.querySelectorAll('.workspace').length"),
    1,
  )
  assert.deepEqual(tested, new Set(Object.keys(bindings)))
  console.log(tested.size, remap ? 'shortcuts after remap and restart' : 'default shortcuts')
}
