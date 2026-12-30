// SPDX-License-Identifier: GPL-3.0-or-later
// GTK features added to the desktop: welcome tour, unread highlights,
// Markdown files from the system and SVG, Lottie and JSON Lottie previews.
const fs = require('node:fs'),
  path = require('node:path'),
  zlib = require('node:zlib')
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async ({ win, js, wait, count, post, state, capture }) => {
  const profile = process.env.FLOWMUX_DESKTOP_PROFILE
  const service = (q) => js('window.flowmux.service(' + JSON.stringify(q) + ')')
  const button = (label) =>
    wait(`(() => {
      const b = [...document.querySelectorAll('dialog button')].find((b) => b.innerText.trim() === ${JSON.stringify(label)})
      if (!b || b.disabled) return false
      b.click()
      return true
    })()`)
  await count('.terminal .xterm', 1)

  const size = win.getContentSize()
  const zoom = win.webContents.getZoomFactor()
  const views = [
    [...size, zoom],
    [1024, 640, 1.25],
    [600, 350, 1],
    [900, 600, 2],
    [600, 350, 2],
  ]
  for (const [width, height, factor] of views) {
    win.setContentSize(width, height)
    win.webContents.setZoomFactor(factor)
    post({ welcome: true })
    await wait("document.querySelector('.welcome h3')?.innerText === 'Agent completion'")
    for (let page = 1; page <= 6; page++) {
      if (page > 1) await button('Next')
      await wait(`document.querySelector('.welcome [aria-live]')?.innerText === '${page} / 6'`)
      await js(
        "document.querySelector('.welcome img').decode().then(() => document.fonts.ready).then(() => true)",
      )
      const layout = await js(`(() => {
        const d = document.querySelector('dialog.welcome')
        const font = s => parseFloat(getComputedStyle(d.querySelector(s)).fontSize)
        return {
          viewport: [innerWidth, innerHeight],
          overflow: [d.scrollWidth - d.clientWidth, d.scrollHeight - d.clientHeight],
          image: d.querySelector('img').height,
          title: font('h3'),
          body: font('p'),
        }
      })()`)
      if (page === 2) await capture('welcome-' + width + '-' + factor)
      const info = 'Welcome page ' + page + ' ' + JSON.stringify(layout)
      assert.deepEqual(layout.overflow, [0, 0], info)
      assert.ok(layout.image > 0 && layout.title > layout.body && layout.body >= 13, info)
    }
    await wait("document.querySelector('.welcome h3').innerText === 'Workspace overview'")
    await button('Get started')
    await count('.welcome', 0)
  }
  win.webContents.setZoomFactor(zoom)
  win.setContentSize(...size)
  console.log('All six welcome pages fit the dialog at five sizes and zoom levels')

  const id = Object.keys(state().pids)[0]
  // ConPTY can repaint the grid after startup or a resize. Wait for this
  // shell's title to make the round trip before injecting test rows.
  const ready = async (title) => {
    if (process.platform !== 'win32') return
    const { ipcMain } = require('electron')
    let seen = false
    const listener = (_, m) => {
      if (m.op === 'titleSignal' && m.id === id && m.title === title) seen = true
    }
    ipcMain.on('desktop:command', listener)
    try {
      const data = "$Host.UI.RawUI.WindowTitle='" + title + "'\r"
      await js('window.flowmux.send(' + JSON.stringify({ op: 'input', id, data }) + ')')
      for (let i = 0; !seen && i < 200; i++) await delay(50)
      assert.ok(seen, 'PowerShell acknowledged ' + title)
    } finally {
      ipcMain.off('desktop:command', listener)
    }
  }
  if (process.platform === 'win32') {
    await ready('flowmux-selection-ready')
    // This process belongs to the isolated window. Never touch the real clipboard.
    const { ipcMain } = require('electron')
    const actions = []
    for (const verb of ['paste', 'copy']) {
      ipcMain.removeAllListeners('desktop:' + verb)
      ipcMain.on('desktop:' + verb, (_, text) =>
        actions.push(verb === 'copy' ? [verb, text] : verb),
      )
    }
    const mouse = (ctrlKey) =>
      js(`(() => {
        const el = document.querySelector('.xterm-screen')
        let delivered = 0
        const report = () => delivered++
        el.addEventListener('mousedown', report)
        for (const type of ['mousedown', 'mouseup', 'contextmenu'])
          el.dispatchEvent(new MouseEvent(type, {
            bubbles: true, cancelable: true, button: 2, ctrlKey: ${ctrlKey}, clientX: 420, clientY: 200,
          }))
        el.removeEventListener('mousedown', report)
        return delivered
      })()`)
    post({ id, bytes: Buffer.from('\x1b[?1000h\x1b[?1006h'), fixture: 'rows' })
    await wait("document.querySelector('.xterm')?.classList.contains('enable-mouse-events')")
    assert.equal(await mouse(false), 0)
    await count('dialog.menu', 0)
    assert.equal(await mouse(true), 0)
    await count('dialog.menu', 1)
    await js("document.querySelector('dialog.menu').dispatchEvent(new Event('cancel'))")
    await count('dialog.menu', 0)
    assert.deepEqual(actions, ['paste'])
    post({ id, bytes: Buffer.from('\x1b[?1000l\x1b[?1006l\x1b[2J\x1b[Hcopytest'), fixture: 'rows' })
    await wait("!document.querySelector('.xterm').classList.contains('enable-mouse-events')")
    // Send both buttons through the same DOM surface. Native hit testing
    // can still use the previous zoom in a hidden window without captures.
    await js(`(() => {
      const screen = document.querySelector('.xterm-screen')
      const r = screen.getBoundingClientRect()
      for (const detail of [1, 2])
        for (const type of ['mousedown', 'mouseup'])
          screen.dispatchEvent(new MouseEvent(type, {
            detail, bubbles: true, cancelable: true, button: 0,
            buttons: type === 'mousedown' ? 1 : 0,
            clientX: r.left + 4, clientY: r.top + 6,
          }))
    })()`)
    await mouse(false)
    await mouse(false)
    await count('dialog.menu', 0)
    assert.deepEqual(actions, ['paste', ['copy', 'copytest'], 'paste'])
    console.log('Windows right click and Ctrl+right click each used a single destination')
  }
  await service({ op: 'options', options: { agent_notification_target: 'workspace' } })
  // An approval request stays unread even when the test window has focus.
  post({ id, bytes: Buffer.from('\x1b]9;Approval required\x07'), fixture: 'rows' })
  await wait("!!document.querySelector('.ws-target.attention')")
  await service({ op: 'options', options: { agent_notification_target: 'agent_bar' } })
  await count('.ws-target.attention', 0)
  console.log('Unread notices highlight the workspace only when chosen')

  // A wide alternate screen used to lose columns beyond 240. Change its
  // right edge while the overview stays open and check the painted pixels.
  const print = (s) => post({ id, bytes: Buffer.from(s), fixture: 'rows' })
  win.webContents.setZoomFactor(0.4)
  await wait("document.querySelector('.xterm-screen').clientWidth > 2500")
  await ready('flowmux-overview-ready')
  print('\x1b[?1049h\x1b[2J\x1b[1;245H\x1b[48;2;12;208;64m\x1b[K\x1b[0m')
  const overview = () =>
    js(
      "document.dispatchEvent(new KeyboardEvent('keydown',{key:'k',ctrlKey:true,altKey:true,bubbles:true}))",
    )
  await overview()
  const colorAt = (r, g, b) =>
    wait(
      '(() => {const c=document.querySelector(".mini-pane canvas");' +
        'if(!c?.width || c.width>720 || !c.height || c.height>480)return false;' +
        'const p=c.getContext("2d").getImageData(c.width-3,1,1,1).data;return ' +
        'p[0]===' +
        r +
        '&&p[1]===' +
        g +
        '&&p[2]===' +
        b +
        '})()',
    )
  await colorAt(12, 208, 64)
  await js(`(() => {
    const canvas = document.querySelector('.mini-pane canvas')
    const observer = new MutationObserver((changes) => {
      if (changes.some(c => c.oldValue === canvas.getAttribute(c.attributeName)))
        canvas.dataset.reset = 'yes'
    })
    observer.observe(canvas, {attributeOldValue:true,attributeFilter:['width','height']})
  })()`)
  print('\x1b[1;245H\x1b[48;2;68;112;176m\x1b[K\x1b[0m')
  await colorAt(68, 112, 176)
  assert.equal(await js("document.querySelector('.mini-pane canvas').dataset.reset"), undefined)
  await overview()
  await count('.overview', 0)
  print('\x1b[?1049l')
  win.webContents.setZoomFactor(zoom)
  console.log('Wide alternate screen kept both edges and live colors in the overview')

  const md = path.join(profile, 'notes.md')
  fs.writeFileSync(md, '# Reader check\n\nOpened from the system.\n')
  const tabs = await js("document.querySelectorAll('.tab').length")
  require('electron').app.emit('second-instance', {}, [process.execPath, md], profile)
  await count('.tab', tabs + 1)
  await wait("!!document.querySelector('iframe.editor.markdown')")
  console.log('A Markdown file from a second launch opened in Markdown Preview')

  const pane = await js(
    "document.querySelector('.tab.is-active').closest('[data-pane]').dataset.pane",
  )
  const open = (file) =>
    js(
      `window.flowmux.send(${JSON.stringify({ op: 'surface', kind: 'editor', pane, value: file })})`,
    )
  // Copy the worker's displayed pixels because the canvas itself was transferred.
  const preview = (check) => `(() => {
    const c = document.querySelector('.image-view canvas')
    if (!c) return false
    const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true })
    ctx.drawImage(c, 0, 0, 80, 40)
    return ${check}
  })()`
  const svg = path.join(profile, 'icon.svg')
  fs.writeFileSync(
    svg,
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20">' +
      '<rect width="20" height="20" fill="red"/><text x="21" y="16" font-size="16">한</text></svg>',
  )
  await open(svg)
  await wait("document.querySelector('.tab.is-active')?.innerText.includes('icon.svg')")
  const painted = preview(`Math.abs(c.width - 2 * c.height) <= 1 &&
    ctx.getImageData(20, 20, 1, 1).data.join() === '255,0,0,255' &&
    ctx.getImageData(42, 0, 38, 40).data.some(value => value > 0)`)
  await wait(painted)
  await capture('thorvg-svg')
  const width = await js("document.querySelector('.image-view canvas').width")
  win.setContentSize(740, 480)
  await wait(preview('c.width < ' + width))
  await wait(painted)
  win.setContentSize(...size)
  const invalid = path.join(profile, 'invalid.svg')
  fs.writeFileSync(invalid, 'invalid')
  await open(invalid)
  await wait("document.body.innerText.includes('Could not render preview')")
  await count('.image-view canvas', 0)
  const animation = JSON.stringify({
    v: '5.7.0',
    fr: 30,
    ip: 0,
    op: 30,
    w: 80,
    h: 80,
    layers: [0, 15].map((ip) => ({
      ty: 4,
      ip,
      op: ip + 15,
      st: 0,
      ks: {
        o: { a: 0, k: 100 },
        r: { a: 0, k: 0 },
        p: { a: 0, k: [40, 40, 0] },
        a: { a: 0, k: [0, 0, 0] },
        s: { a: 0, k: [100, 100, 100] },
      },
      shapes: [
        { ty: 'rc', p: { a: 0, k: [0, 0] }, s: { a: 0, k: [40, 40] }, r: { a: 0, k: 0 } },
        { ty: 'fl', c: { a: 0, k: ip ? [0, 0, 1, 1] : [1, 0, 0, 1] }, o: { a: 0, k: 100 } },
      ],
    })),
  })
  const broken = zip('animations/a.json', animation)
  broken.writeUInt32LE(animation.length + 1, broken.readUInt32LE(broken.length - 6) + 24)
  fs.writeFileSync(path.join(profile, 'broken.lottie'), broken)
  await open(path.join(profile, 'broken.lottie'))
  await wait("document.body.innerText.includes('Damaged .lottie archive')")
  await count('.image-view canvas', 0)
  for (const name of ['spin.lottie', 'spin.json']) {
    const file = path.join(profile, name)
    fs.writeFileSync(file, name.endsWith('.json') ? animation : zip('animations/a.json', animation))
    await open(file)
    await wait(`document.querySelector('.tab.is-active')?.innerText.includes('${name}')`)
    for (const color of ['255,0,0,255', '0,0,255,255', '255,0,0,255'])
      await wait(preview(`ctx.getImageData(40, 20, 1, 1).data.join() === '${color}'`))
    console.log('ThorVG looped', name)
  }
  await js(`[...document.querySelectorAll('[role=tab]')].find(t => t.innerText.includes('icon.svg')).click()`)
  await wait(painted)
  fs.writeFileSync(path.join(profile, 'plain.json'), '{"name":"plain"}')
  await open(path.join(profile, 'plain.json'))
  await wait("document.querySelector('.tab.is-active')?.innerText.includes('plain.json')")
  await wait("!document.querySelector('.image-view') && !!document.querySelector('iframe.editor')")
  const editorSize = `(() => {
    const d = document.querySelector('iframe.editor')?.contentDocument
    const lines = d?.querySelector('.view-lines')
    return lines && parseFloat(d.defaultView.getComputedStyle(lines).fontSize)
  })()`
  await wait(editorSize)
  const mac = process.platform === 'darwin'
  assert.equal(await js(editorSize), mac ? 12 : 16, 'Monaco defaults to 12 pt')
  await service({ op: 'options', options: { font_size: 15, zoom_percent: 120 } })
  await wait(editorSize + (mac ? '===15' : '===20'))
  assert.ok(Math.abs(win.webContents.getZoomFactor() - 1.2) < 0.01)
  console.log('Editor uses point conversion with one page zoom')
  console.log('SVG, .lottie and Lottie JSON previewed; other JSON opened in the editor')
  const active = "document.querySelector('iframe.editor:not([hidden])')?.contentDocument"
  for (const [name, ext] of [['second', 'rs'], ['third', 'ts']]) {
    const file = path.join(profile, name + '.' + ext)
    const type = ext === 'rs' ? 'u32' : 'string'
    fs.writeFileSync(file, `const ${name}: ${type} = 42;`)
    await open(file)
    await wait(active + "?.querySelector('.view-lines')?.textContent.includes('" + name + "')")
    // A loaded shell with a failed dynamic language import still displays plain text.
    await wait(`[...${active}.querySelectorAll('.view-line span span')].some(t => t.innerText.trim() === 'const')`)
    if (ext === 'ts') await wait(active + ".querySelector('.squiggly-error')")
    await count('iframe.editor[hidden]', 1)
  }
  console.log('Rust and TypeScript highlighted keywords and the TypeScript worker flagged the invalid assignment')
  await js("document.dispatchEvent(new KeyboardEvent('keydown', { key:'f', ctrlKey:true, shiftKey:true, bubbles:true }))")
  await wait(active + ".querySelector('#search-dialog')?.open")
  assert.ok(!await js("document.querySelector('iframe.editor[hidden]').contentDocument.querySelector('#search-dialog').open"))
  console.log('Only the previous editor stayed mounted and workspace search opened in the visible editor')
}
// One deflated entry, as .lottie archives store their animation.
function zip(name, text) {
  const raw = Buffer.from(text),
    data = zlib.deflateRawSync(raw),
    file = Buffer.from(name)
  const local = Buffer.alloc(30)
  local.writeUInt32LE(0x04034b50, 0)
  local.writeUInt16LE(8, 8)
  local.writeUInt32LE(data.length, 18)
  local.writeUInt32LE(raw.length, 22)
  local.writeUInt16LE(file.length, 26)
  const head = Buffer.alloc(46)
  head.writeUInt32LE(0x02014b50, 0)
  head.writeUInt16LE(8, 10)
  head.writeUInt32LE(data.length, 20)
  head.writeUInt32LE(raw.length, 24)
  head.writeUInt16LE(file.length, 28)
  const end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054b50, 0)
  end.writeUInt16LE(1, 10)
  end.writeUInt32LE(head.length + file.length, 12)
  end.writeUInt32LE(30 + file.length + data.length, 16)
  return Buffer.concat([local, file, data, head, file, end])
}
