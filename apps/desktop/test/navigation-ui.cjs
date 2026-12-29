// SPDX-License-Identifier: GPL-3.0-or-later
// Keys typed right after a tab or workspace switch, and links to a heading.
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const delay = require('node:timers/promises').setTimeout

module.exports = async ({ wc, js, wait, count, click, state, post }) => {
  const root = process.env.FLOWMUX_DESKTOP_PROFILE
  const send = (q) => js('window.flowmux.send(' + JSON.stringify(q) + ')')
  const until = async (read, wanted, label) => {
    let value
    for (let i = 0; i < 400; i++) {
      value = await read()
      if (wanted(value)) return value
      await delay(50)
    }
    assert.fail(label + ': ' + JSON.stringify(value))
  }
  const space = () => state().spaces.find((w) => w.id === state().current)
  const press = (keyCode, modifiers = []) => {
    wc.sendInputEvent({ type: 'keyDown', keyCode, modifiers })
    if (!modifiers.length) wc.sendInputEvent({ type: 'char', keyCode: keyCode === 'Enter' ? '\r' : keyCode })
    wc.sendInputEvent({ type: 'keyUp', keyCode, modifiers })
  }
  const point = (selector) => js(`(()=>{const r=document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();return [Math.round(r.x+r.width/2),Math.round(r.y+r.height/2)]})()`)
  const pointer = ([x, y]) => {
    for (const type of ['mouseDown', 'mouseUp']) wc.sendInputEvent({ type, x, y, button: 'left', clickCount: 1 })
  }

  // Each shell appends its own name, so the file shows which one got the keys.
  const out = path.join(root, 'typed')
  await count('.xterm', 1)
  const first = space().root.content.active
  await click('Add tab')
  await count('.tab', 2)
  const second = space().root.content.active
  const names = { [first]: 'first', [second]: 'second' }
  for (const id of [first, second])
    await send({ op: 'input', id, data: `m=${names[id]}; cd '${root}'; echo ready-$m >> typed\r` })
  const typed = () => (fs.existsSync(out) ? fs.readFileSync(out, 'utf8').trim().split('\n') : [])
  await until(typed, (lines) => lines.length === 2, 'Shells')
  const check = async (label, start) => {
    const before = typed().length
    await start()
    for (const c of `echo ${label}-$m >> typed`) press(c)
    press('Enter')
    const lines = await until(typed, (value) => value.length > before, label)
    assert.equal(lines.at(-1), label + '-first', 'Keys went to the previous terminal')
  }
  const show = async (id) => {
    await send({ op: 'activate', id })
    await wait(`document.querySelector('.tab.is-active').dataset.surface===${JSON.stringify(id)}`)
    await delay(150)
  }
  for (const label of ['tab', 'terminal', 'shortcut']) {
    await show(second)
    const tab = await point(`.tab[data-surface="${first}"] [role=tab]`), screen = await point('.screen')
    await check(label, () => {
      if (label === 'shortcut') return press('Left', [process.platform === 'darwin' ? 'meta' : 'control', 'shift'])
      pointer(tab)
      if (label === 'terminal') pointer(screen)
    })
  }
  await show(first)
  const home = state().current
  await click('New workspace')
  await until(() => state().current, (id) => id !== home, 'New workspace')
  await count('.xterm', 1)
  await delay(150)
  const row = await point('.workspace button')
  await check('workspace', () => pointer(row))

  // A later switch by another client wins after the local one has settled.
  await send({ op: 'activate', id: second })
  await wait(`document.querySelector('.tab.is-active').dataset.surface===${JSON.stringify(second)}`)

  const filler = 'filler paragraph\n\n'.repeat(120)
  fs.writeFileSync(path.join(root, 'b.md'), '# Top\n\n' + filler + '## 두번째 절\n\n[c](c.md?x=1#section-two)\n\n' + filler)
  fs.writeFileSync(path.join(root, 'c.md'), '# Top\n\n' + filler + '## Section two\n\n' + filler)
  const chat = async (text, keyboard = false) => {
    await send({ op: 'surface', kind: 'chat', value: 'codex', pane: space().root.id })
    await count('.conversation', 1)
    const id = space().root.content.active
    post({ chat: id, status: 'working', automatic: 'link' })
    post({ chat: id, status: 'done', elapsed: 1, text })
    await count('.chat-link[data-file]', 1)
    if (keyboard) {
      await js("document.querySelector('.chat-link[data-file]').focus()")
      press('Enter')
    } else pointer(await point('.chat-link[data-file]'))
  }
  // A frame that is replaced while it handles a request may never reply. Read
  // again or check the result instead of waiting for that reply.
  const answer = (reply) => Promise.race([reply.catch(() => null), delay(2000, null)])
  const readers = () => wc.mainFrame.frames.filter((f) => f.url.endsWith('/markdown.html'))
  const reader = () => readers().at(-1)
  const preview = path.join(root, 'preview.png')
  fs.writeFileSync(preview, require('./local-image.cjs').png)
  await chat('[변경된 갤러리 미리보기](\u200c' + preview + ')')
  await wait("document.querySelector('.image-view img')?.naturalWidth === 64")
  const { active, surfaces } = space().root.content
  assert.equal(surfaces.find(t => t.id === active).kind.session.active_file, preview)
  await chat('[문서](b.md)')
  await until(() => reader() && answer(reader().executeJavaScript("document.querySelector('main h1')?.innerText")),
    text => text === 'Top', 'Markdown preview from chat')
  assert.equal(await js("document.querySelector('.md-actions .highlight').innerText"), 'Edit')
  pointer(await point('.md-actions .highlight'))
  const lines = "document.querySelector('iframe.editor:not([hidden])')?.contentDocument?.querySelector('.view-lines')"
  await wait(lines + "?.textContent.includes('Top')")
  await count('iframe.markdown', 0)
  await chat('`b.md:243`', true)
  await wait(lines + "?.textContent.includes('두번째')")
  await count('iframe.markdown', 0)

  const heading = (name) => until(
    async () => {
      const tops = await Promise.all(readers().map((f) => answer(f.executeJavaScript(
        // A frame without a size reports 0 for every position.
        `scrollY ? Array.from(document.querySelectorAll('h2')).find((h) => h.innerText === ${JSON.stringify(name)})?.getBoundingClientRect().top : null`,
      ))))
      return tops.find((y) => typeof y === 'number')
    },
    (y) => y < 100,
    'The reader did not open at ' + name,
  )
  await chat('[link](b.md#두번째-절)')
  await heading('두번째 절')
  // A reader that is already running loads the next document before its frame has a size.
  const [x, y] = await readers()[0].executeJavaScript(
    "(()=>{const r=document.querySelector('a').getBoundingClientRect();return [r.x+4,r.y+8]})()")
  // Links need a trusted click, and the sandboxed frame has its own input target.
  const targets = []
  const attached = (_, method, params) => method === 'Target.attachedToTarget' && targets.push(params)
  const cdp = (method, params, session) => wc.debugger.sendCommand(method, params, session)
  wc.debugger.attach('1.3')
  wc.debugger.on('message', attached)
  try {
    await cdp('Target.setAutoAttach', { autoAttach: true, waitForDebuggerOnStart: false, flatten: true })
    const frame = await until(() => targets.find((t) => t.targetInfo.url.endsWith('/markdown.html')), Boolean, 'Reader target')
    for (const type of ['mousePressed', 'mouseReleased'])
      await answer(cdp('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1 }, frame.sessionId))
  } finally {
    wc.debugger.detach()
  }
  await heading('Section two')
  // Saving the file loads a new version. Stay at the part being read.
  const reading = () => reader() && answer(reader().executeJavaScript(
    `[Array.from(document.querySelectorAll('h2'))[0]?.getBoundingClientRect().top, innerHeight, document.body.innerText.includes('added line')]`,
  ))
  await reader().executeJavaScript('scrollBy(0, -300)')
  await delay(300)
  const [before] = await reading()
  fs.appendFileSync(path.join(root, 'c.md'), 'added line\n')
  const [after] = await until(reading, (value) => value?.[1] && value[2], 'The reader did not reload')
  await delay(300)
  assert.ok(before > 200 && Math.abs((await reading())[0] - before) < 5, `Reload moved the heading from ${before} to ${after}`)

  const binary = path.join(root, 'clip.mp4')
  fs.writeFileSync(binary, Buffer.alloc(3))
  const { shell } = require('electron')
  const { openPath } = shell
  const opened = []
  shell.openPath = async file => {
    opened.push(file)
    return ''
  }
  try {
    await chat('[clip](\u200cclip.mp4)', true)
    await wait("document.querySelector('dialog.alert')?.innerText.includes('clip.mp4')")
    pointer(await point('dialog.alert button[type=button]'))
    await count('dialog', 0)
    pointer(await point('.chat-link[data-file]'))
    await count('dialog.alert button.danger', 1)
    assert.deepEqual(opened, [])
    pointer(await point('dialog.alert button.danger'))
    await until(() => opened.length, Boolean, 'Open externally')
    assert.deepEqual(opened, [binary])
    await count('.conversation', 1)
  } finally {
    shell.openPath = openPath
  }
  console.log('Keys followed tab switches. Chat links opened images, Markdown previews, source lines and headings. Binary links required confirmation. Reload kept the reading position.')
}
