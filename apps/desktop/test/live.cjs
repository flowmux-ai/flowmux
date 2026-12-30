// SPDX-License-Identifier: GPL-3.0-or-later
// Integration harness for an isolated app window, never an existing session.
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async (win, paths, post, state, connection) => {
  const wc = win.webContents
  if (process.env.FLOWMUX_TEST_VISIBLE === '1') {
    for (let i = 0; i < 100 && !win.isVisible(); i++) await delay(50)
    assert.ok(win.isVisible(), 'The application window never became visible')
  }
  const dimensions = {}
  const capture = async (label, wc = win.webContents) => {
    if (!process.env.FLOWMUX_CAPTURE) return
    await wc.executeJavaScript('document.fonts.ready.then(()=>true)')
    await delay(580)
    dimensions[label] =
      await wc.executeJavaScript(`['aside','.tabbar','.controls','.tab.is-active','.agents','dialog','.inbox','.drop-zone','.ws-target','.agent-entry','.choices','.focused .tab.is-active','.empty-workspaces','.workspace.active','.ws-agent','.agent-label','.agent-desc','aside nav','.workspace:nth-child(2)','.workspace:nth-child(3)','.workspace:nth-child(4)','.ws-agent .path','.agents>.row','.screen','.project-panel','.editor:not([style*="none"])','.review-notes','.opt-fields','.opt-header','input[name=cursor_blink_interval_ms]','.key-list','.option-modal','.option-modal .option-modal','.compose','.mention-menu','.suggest-header','.mention-menu [aria-selected=true]','.suggest-name','.suggest-description','.suggest-hint','.flow-strip','.md-actions','.web-pane form','.blank-page img','.page-underlay','.bookmark-entry','.download-row','.download-file','.download-list','.chat-approval','.page-dialog h2','.page-dialog p','.page-dialog input','.page-dialog .actions','.page-dialog button','.page-dialog button[type=submit]','.browser-task-bar','.browser-detail','.browser-result','.pane:has(.web-pane) .tab.is-active'].map(selector=>{
      const r=document.querySelector(selector)?.getBoundingClientRect()
      return r?[selector,...[r.x,r.y,r.width,r.height].map(Math.round)]:null
    }).filter(Boolean)`)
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
    const q = 'document.querySelector(\'button[aria-label="' + title + '"]\')'
    // A render between separate lookup and click calls can replace the control.
    await wait(`(() => {
      const button = ${q}
      if (!button) return false
      button.click()
      return true
    })()`)
  }
  const count = (selector, n) =>
    wait('document.querySelectorAll(' + JSON.stringify(selector) + ').length===' + n)
  const context = (selector) =>
    js(`{
    const el=document.querySelector(${JSON.stringify(selector)})
    const r=el.getBoundingClientRect()
    el.dispatchEvent(new MouseEvent("contextmenu",{bubbles:true,clientX:r.x+r.width*.65,clientY:r.y+r.height*.55}))
  }`)
  await js("window.addEventListener('error',e=>console.error(e.error?.stack||e.message))")
  const hasCanvas = "!!document.querySelector('.xterm-screen > canvas:not(.xterm-link-layer)')"
  const scrollTerminal = () =>
    js("document.querySelector('.xterm').dispatchEvent(new WheelEvent('wheel', { bubbles: true }))")
  if (process.env.FLOWMUX_TEST_GPU) {
    await count('.terminal .xterm', 1)
    if (process.platform === 'darwin') {
      await delay(500)
      assert.equal(await js(hasCanvas), false, 'A new shell starts with the DOM renderer')
      await scrollTerminal()
    } else if (win.isVisible()) await wait(hasCanvas)
    else await scrollTerminal()
    const status = require('electron').app.getGPUFeatureStatus()
    const surface =
      "document.querySelector('.xterm-screen > canvas:not(.xterm-link-layer)')?.getContext('webgl2')"
    const renderer = await js(`(() => {
      const gl=window.oldContext=${surface}
      if(!gl) return null
      const ext=gl.getExtension('WEBGL_debug_renderer_info')
      return gl.getParameter(ext?.UNMASKED_RENDERER_WEBGL || gl.RENDERER)
    })()`)
    console.log(
      'Terminal GPU',
      JSON.stringify({ renderer, webgl: status.webgl, compositing: status.gpu_compositing }),
    )
    assert.ok(renderer, 'Expected accelerated xterm WebGL2')
    assert.doesNotMatch(renderer, /swiftshader|llvmpipe|softpipe|software/i)
    assert.equal(status.gpu_compositing, 'enabled')
    const visible = process.env.FLOWMUX_TEST_VISIBLE === '1'
    let hiddenDraws
    if (visible) {
      // Count actual GL work and live blink timers in this disposable renderer.
      await js(`(() => {
        const active = window.blinkTimers = new Set()
        const start = window.setInterval, stop = window.clearInterval
        window.setInterval = (fn, ms, ...args) => {
          const timer = start(fn, ms, ...args)
          if (ms === 530) active.add(timer)
          return timer
        }
        window.clearInterval = timer => { active.delete(timer); stop(timer) }
        const gl = window.oldContext
        const draw = gl.drawElementsInstanced.bind(gl)
        const clear = gl.clear.bind(gl)
        window.clears = 0
        gl.clear = (...args) => { window.clears++; return clear(...args) }
        window.draws = 0
        gl.drawElementsInstanced = (...args) => { window.draws++; draw(...args) }
        document.querySelector('.xterm-helper-textarea').focus()
      })()`)
      const id = paths.keys().next().value
      const print = (text) => post({ id, bytes: Buffer.from(text), fixture: 'rows' })
      await delay(1400)
      print('\x1b[?25l')
      await delay(500)
      await js('window.draws = 0')
      await delay(1400)
      hiddenDraws = await js('window.draws')
      const statusLine = '\x1b[H\x1b[32mstatus\x1b[0m'
      const pixels = async () => {
        const bounds = await js(`(() => {
          const {x,y}=document.querySelector('.xterm-screen').getBoundingClientRect()
          return {x:Math.round(x),y:Math.round(y),width:90,height:32}
        })()`)
        return (await wc.capturePage(bounds)).toBitmap()
      }
      print(statusLine)
      await delay(300)
      const green = await pixels()
      await js('window.draws = window.clears = 0')
      for (let i = 0; i < 5; i++) {
        print(statusLine)
        await delay(80)
      }
      assert.equal(await js('window.draws + window.clears'), 0, 'Identical TUI frames should reuse the canvas')
      assert.ok(green.equals(await pixels()), 'A skipped frame must preserve the terminal pixels')
      print('\x1b[H\x1b[31mstatus\x1b[0m')
      await wait('window.draws > 0 && window.clears > 0')
      await delay(200)
      assert.ok(!green.equals(await pixels()), 'An ANSI color change must repaint the same glyphs')
      print('\x1b[?25h')
      await delay(500)
      await js('window.draws = 0')
      await wait('window.draws > 0')
    }
    // Inspect the replacement grid at insertion, before a slow test driver
    // could miss the DOM frame and see only the later WebGL canvas.
    await js(`{
      const old = document.querySelector('.xterm-screen')
      const observer = new MutationObserver(() => {
        const grid = document.querySelector('.xterm-screen')
        if (!grid || grid === old) return
        window.firstGridWasDOM = !grid.querySelector('canvas:not(.xterm-link-layer)')
        observer.disconnect()
      })
      observer.observe(document.querySelector('.pane'), { childList: true, subtree: true })
    }`)
    await click('Add tab')
    await count('.tab', 2)
    await wait('window.oldContext.isContextLost()')
    assert.equal(await js('window.firstGridWasDOM'), true)
    await scrollTerminal()
    await wait(surface + '?.isContextLost()===false')
    if (visible) {
      for (let i = 0; i < 6; i++) {
        await js('window.oldContext=' + surface + ';true')
        await js('document.querySelector(".tab:not(.is-active) [role=tab]").click()')
        await wait('window.oldContext.isContextLost()')
        await scrollTerminal()
        await wait(surface + '?.isContextLost()===false')
        await js("document.querySelector('.xterm-helper-textarea').focus()")
        await delay(750)
      }
      const activeTimers = await js('window.blinkTimers.size')
      console.log('Hidden cursor GL draws', hiddenDraws, 'remaining blink timers', activeTimers)
      assert.equal(hiddenDraws, 0)
      assert.equal(activeTimers, 1)
    }
    console.log('Hardware WebGL2 released the hidden tab and rendered its replacement')
    return
  }
  if (process.env.FLOWMUX_TEST_COMPOSITION) {
    // Chromium's composition path in an isolated, focused renderer. No OS
    // keyboard layout change, external IME driver or global input injection.
    const { app, ipcMain } = require('electron')
    await count('.terminal .xterm', 1)
    await js("document.querySelector('.xterm-helper-textarea').focus()")
    await wait("document.activeElement.matches('.xterm-helper-textarea')")
    const id = paths.keys().next().value
    const input = []
    const record = (_, m) => {
      // PowerShell can ask ConPTY for the cursor position during startup.
      if (m.op === 'input' && m.id === id && !/^\x1b\[\d+;\d+R$/.test(m.data))
        input.push(m.data)
    }
    wc.debugger.attach()
    ipcMain.on('desktop:command', record)
    const compose = (text) =>
      wc.debugger.sendCommand('Input.imeSetComposition', {
        text, selectionStart: text.length, selectionEnd: text.length,
      })
    try {
      await compose('ㅎ')
      await compose('하')
      await compose('한')
      await wait("document.querySelector('.composition-view').textContent === '한'")
      assert.equal(input.join(''), '')
      await wc.debugger.sendCommand('Input.insertText', { text: '한' })
      await delay(150)
      await compose('ㄱ')
      await compose('글')
      await wc.debugger.sendCommand('Input.insertText', { text: '글' })
      await delay(150)
      await compose('취소')
      await compose('')
      await delay(150)
      assert.equal(input.join(''), '한글')
      console.log('Korean composition committed once and cancelled text stayed out of the PTY')
    } finally {
      ipcMain.off('desktop:command', record)
      wc.debugger.detach()
    }
    app.setAccessibilitySupportEnabled(true)
    await wait("!!document.querySelector('.xterm-accessibility [role=listitem]')")
    console.log('Live accessibility support exposed the terminal rows')
    return
  }
  if (process.env.FLOWMUX_TEST_IME) {
    // scripts/test-terminal-ime-gui.py drives a private X11 display and IBus.
    await count('.terminal .xterm', 1)
    win.show()
    win.focus()
    if (process.env.FLOWMUX_TEST_READER) {
      await wait("!!document.querySelector('.xterm-accessibility [role=listitem]')")
      assert.equal(require('electron').app.isAccessibilitySupportEnabled(), true)
      console.log('Terminal accessibility enabled and rows visible to screen readers')
    }
    const done = require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'ime.done')
    for (let i = 0; i < 400; i++) {
      if (require('node:fs').existsSync(done)) return
      await delay(100)
    }
    throw Error('Timed out waiting for the isolated input driver')
  }
  if (process.env.FLOWMUX_TEST_CWD) {
    await count('.terminal .xterm', 1)
    const fs = require('node:fs')
    const path = require('node:path')
    const win = process.platform === 'win32'
    // Windows forbids ? in names. Brackets and apostrophes exercise PowerShell
    // quoting. Stay within the 17-character tab title so the label keeps 작업.
    const cwd = path.join(
      process.env.FLOWMUX_DESKTOP_PROFILE,
      win ? "# %23 [x]'q' 작업" : '# ? % %23 작업',
    )
    fs.mkdirSync(cwd)
    const foreign = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'foreign')
    fs.mkdirSync(foreign)
    const id = Object.keys(state().pids)[0]
    const current = () => state().spaces[0].root.content.surfaces.find((t) => t.id === id).kind.cwd
    const starting = current()
    const until = async (check) => {
      for (let i = 0; i < 100; i++) {
        if (check()) return
        await delay(50)
      }
      const screen = await js("document.querySelector('.xterm-rows')?.innerText")
      throw Error('OSC directory did not reach host: ' + JSON.stringify(state()) + '\n' + screen)
    }
    const osc = (host, dir) =>
      post({
        id,
        bytes: Buffer.from(
          '\x1b]7;file://' +
            host +
            // Windows shell integrations report file://host/C:/dir.
            (win ? '/' + dir.replaceAll('\\', '/') : dir)
              .split('/')
              .map(encodeURIComponent)
              .join('/') +
            '\x07',
        ),
        fixture: 'rows',
      })
    const renameTab = async (title) => {
      await js(
        'document.querySelector(".focused .tab.is-active [role=tab]").dispatchEvent(new MouseEvent("dblclick",{bubbles:true}))',
      )
      await count('dialog[open] input', 1)
      await js(
        `document.querySelector("dialog input").value=${JSON.stringify(title)};document.querySelector("dialog form").requestSubmit()`,
      )
      await count('dialog', 0)
    }
    await delay(500)
    await js(`window.flowmux.send({op:'titleSignal',id:${JSON.stringify(id)},title:'Editing'})`)
    await wait('document.querySelector(".ws-target strong").innerText==="Editing"')
    await renameTab('Pinned')
    await wait('document.querySelector(".ws-target strong").innerText==="Pinned"')
    osc(require('node:os').hostname(), cwd)
    await until(() => current() === cwd)
    assert.equal(await js('document.querySelector(".ws-target strong").innerText'), 'Pinned')
    await renameTab('')
    await wait('document.querySelector(".tab.is-active").innerText.includes("작업")')
    osc('foreign.invalid', foreign)
    await delay(150)
    assert.notEqual(current(), foreign)
    osc('', starting)
    await until(() => current() === starting)
    await wait('!document.querySelector(".ws-target strong").innerText.includes("작업")')
    // PowerShell reports the new location through the prompt's OSC 9;9.
    const cd = win
      ? "Set-Location -LiteralPath '" + cwd.replaceAll("'", "''") + "'\r"
      : "cd '" + cwd.replaceAll("'", "'\\''") + "'\r"
    await js('window.flowmux.send(' + JSON.stringify({ op: 'input', id, data: cd }) + ')')
    await until(() => current() === cwd)
    await wait('document.querySelector(".tab.is-active").innerText.includes("작업")')
    if (win) {
      const setTitle = (value) =>
        post({ id, bytes: Buffer.from('\x1b]2;' + value + '\x07'), fixture: 'rows' })
      for (const shell of ['C:\\Windows\\PowerShell.EXE', 'C:\\Program Files\\PowerShell\\7\\pwsh.exe']) {
        setTitle('editing 작업.txt')
        await wait('document.querySelector(".tab.is-active").innerText.includes("editing 작업.txt")')
        setTitle(shell)
        await wait('document.querySelector(".tab.is-active").innerText.includes("[x]")')
        await wait('document.title.includes("[x]")')
      }
    }
    // ConEmu progress from tools such as winget must not reach the notification bell.
    post({
      id,
      bytes: Buffer.from('\x1b]9;4;1;50\x07\x1b]9;4;0\x07\x1b]9;12\x07'),
      fixture: 'rows',
    })
    const focused = await js('document.hasFocus()')
    post({ id, bytes: Buffer.from('\x1b]9;Flowmux cwd notice\x07'), fixture: 'rows' })
    await click('Notifications')
    await wait("document.querySelector('.notice-list')?.innerText.includes('Flowmux cwd notice')")
    assert.equal(await js('document.querySelector(".tool.bell").classList.contains("unread")'), !focused)
    await count('.notice-list .notice-open', 1)
    await js('document.querySelector("dialog").dispatchEvent(new Event("cancel",{cancelable:true}))')
    await count('dialog', 0)
    const checkWorkspace = async (n, dir) => {
      await click('New workspace')
      await count('.workspace', n)
      const space = state().spaces.find((w) => w.id === state().current)
      assert.equal(space.cwd, dir)
      assert.equal(space.root.content.surfaces[0].kind.cwd, dir)
    }
    await capture('auto-title')
    await checkWorkspace(2, cwd)
    // A background BEL carries no message. Check the actual OS notification
    // request, including that an explicit OSC message named "Bell" stays intact.
    const { ipcMain } = require('electron')
    const notices = []
    const record = (_, m) => {
      if (m.op === 'notify' && m.id === id) notices.push([m.title, m.message, m.level])
    }
    ipcMain.on('desktop:command', record)
    try {
      const source = state().spaces[0].root.content.surfaces[0].title
      post({ id, bytes: Buffer.from('private output\x07'), fixture: 'rows' })
      await until(() => notices.length >= 1)
      post({ presence: id, process: true, name: 'codex', status: 'working' })
      post({ id, bytes: Buffer.from('\x07\x1b]9;Bell\x07'), fixture: 'rows' })
      await until(() => notices.length >= 3)
      assert.deepEqual(notices, [
        ['Terminal notification', source, 'info'],
        ['Codex notification', source, 'info'],
        ['Flowmux', 'Bell', 'info'],
      ])
    } finally {
      ipcMain.off('desktop:command', record)
      post({ presence: id, process: true, name: null })
    }
    await click('Split right')
    await count('.pane', 2)
    const pane = state().spaces[1].focus
    const chatDir = path.dirname(cwd)
    const request = { op: 'openChat', pane, agent: 'codex', cwd: chatDir }
    await js('window.flowmux.service(' + JSON.stringify(request) + ')')
    await count('.focused .conversation', 1)
    const name = "document.querySelector('.workspace.active strong').innerText"
    const title = "document.querySelector('.focused .tab.is-active [role=tab]').innerText"
    await wait(name + " === 'codex Chat'")
    await renameTab('Review')
    await wait(name + " === 'Review'")
    await renameTab('')
    await wait(name + " === 'codex Chat'")
    const workspace = state().current
    const rename = (name) =>
      js('window.flowmux.send(' + JSON.stringify({ op: 'name', workspace, name }) + ')')
    await rename('Pinned')
    await wait(name + " === 'Pinned'")
    await js("document.querySelector('.focused .tab [role=tab]').click()")
    await wait(title + " !== 'codex Chat'")
    assert.equal(await js(name), 'Pinned')
    await rename('')
    await wait(name + ' === ' + title)
    await js("document.querySelectorAll('.focused .tab [role=tab]')[1].click()")
    await wait(name + " === 'codex Chat'")
    await checkWorkspace(3, chatDir)
    console.log('New workspace inherited the shell directory and the chat directory in a split')
    console.log(
      'Local hostname, foreign hostname rejection, ' +
        (win ? 'PowerShell' : 'Bash') +
        ' special-character cwd and ConEmu status filtering passed',
    )
    return
  }
  if (process.env.FLOWMUX_TEST_IMPORT === 'ssh') {
    await wait('document.body.innerText.includes("SSH disconnected · dev@example.invalid")')
    await count('.terminal .xterm', 1)
    await click('Search all terminals')
    await count('dialog.output', 1)
    await js(`{
      const field=document.querySelector('dialog.output input')
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,'Remote output')
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    await wait('document.querySelector(".output-list")?.innerText.includes("Remote output")')
    await js(`{
      const field=document.querySelector('dialog.output input')
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,'Earlier terminal output')
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    await wait('document.querySelector(".output-list")?.innerText.includes("Earlier terminal output")')
    assert.ok(!state().pids[Object.keys(state().ssh)[0]])
    console.log('Imported SSH output is searchable before connecting')
    if (process.platform !== 'win32') {
      const local = state().spaces[0]
      const id = local.root.content.active
      const request = { op: 'sessionHistory', id, pane: local.focus }
      const call = (q) => js('window.flowmux.service(' + JSON.stringify({ ...request, ...q }) + ')')
      const list = await call({ action: 'list' })
      assert.ok(list.rows.some((row) => row.sessionId === '234_def' && row.terminal))
      await call({ action: 'terminal', sessionId: '234_def', provider: 'cline' })
      const receipt = require('node:path').join(process.env.FLOWMUX_DESKTOP_CWD, 'scoped.txt')
      for (let i = 0; i < 120 && !require('node:fs').existsSync(receipt); i++) await delay(50)
      assert.ok(require('node:fs').existsSync(receipt))
      console.log('Imported Cline terminal launched using the scoped store')
    }
    return
  }
  if (process.env.FLOWMUX_TEST_IMPORT === 'large') {
    const started = Date.now()
    await count('.workspace', Number(process.env.FLOWMUX_TEST_LARGE_SPACES))
    await js(
      "[...document.querySelectorAll('.tab [role=tab]')].find(t=>t.innerText.includes('Codex')).click()",
    )
    await wait("document.querySelector('.transcript')?.innerText.includes('answer 399')")
    console.log('Opened the large import and a chat transcript in', Date.now() - started, 'ms')
    // Exercise the real renderer's normal quit and bounded scrollback export.
    post({ confirmQuit: true })
    await wait("document.querySelector('dialog h2')?.textContent==='Quit Flowmux?'")
    await wait("document.querySelector('dialog .danger')?.innerText==='Quit'")
    await count('dialog .keep', 0)
    return { quit: () => js("document.querySelector('dialog .danger').click()") }
  }
  if (process.env.FLOWMUX_TEST_IMPORT) {
    const reopen = process.env.FLOWMUX_TEST_IMPORT === 'reopen'
    if (!reopen) {
      const { dialog, app } = require('electron')
      const fs = require('node:fs')
      const path = require('node:path')
      const root = path.join(app.getPath('userData'), 'gtk-profiles')
      const source = path.join(process.env.FLOWMUX_DESKTOP_CWD, 'state.json')
      const original = { showOpenDialog: dialog.showOpenDialog, showMessageBox: dialog.showMessageBox }
      let target
      const prompts = []
      const answers = [0, 1, 0, 0]
      dialog.showOpenDialog = async (_win, config) => ({
        filePaths: [config.properties.includes('openFile') ? source : target],
      })
      dialog.showMessageBox = async (_win, config) => {
        prompts.push(config)
        return { response: answers.shift() }
      }
      try {
        await click('Options')
        await count('.opt-fields', 1)
        const choose = async (label) => {
          const button = `[...document.querySelectorAll('.opt-fields button')].find(b=>b.textContent.startsWith('${label}'))`
          await js(button + '.click()')
          await wait('!' + button + '.disabled')
          assert.equal(await js("document.querySelector('.options .warning')?.innerText || ''"), '')
        }
        await choose('Import GTK')
        assert.deepEqual(fs.readdirSync(root), [])
        assert.match(prompts[0].detail, /Images: 1 · Recovered documents: 1/)
        await choose('Import GTK')
        assert.equal(fs.readdirSync(root).length, 1)
        target = path.join(root, fs.readdirSync(root)[0])
        assert.match(fs.readFileSync(path.join(target, 'chat-history.json'), 'utf8'), /GTK response/)
        await choose('Open imported')
        assert.equal(prompts.length, 4)
        assert.ok(prompts.every((p) => p.defaultId === 0 && p.cancelId === 0))
        assert.equal(prompts[3].detail, prompts[2].detail)
        console.log('GTK picker cancellation, creation and explicit profile selection passed')
      } finally {
        Object.assign(dialog, original)
      }
      await js("document.querySelector('.options>.opt-header>button').click()")
      await count('.options', 0)
      await click('Agent sessions')
      await click('Claude sessions')
      await wait("document.querySelector('[data-session-id]')?.innerText.includes('Terminal')")
      await js("document.querySelector('[data-session-id]').click()")
      await wait(
        "document.querySelector('.session-resume:not(:disabled)')?.innerText==='Resume in new tab'",
      )
      await count('.session-chat', 0)
      await click('Close Agent sessions')
    }
    const doc = "document.querySelector('iframe.editor')?.contentDocument"
    async function restoreEditor() {
      await wait(doc + ".querySelector('#recovery-dialog')?.open")
      await capture('import-recovery')
      await js(doc + ".querySelector('#recovery-dialog-restore').click()")
      await wait(doc + ".querySelector('.view-lines')?.textContent.includes('Restored')")
      await wait(doc + ".querySelector('.view-lines')?.textContent.includes('한글')")
      await capture('import-restored')
    }
    if (reopen) {
      await restoreEditor()
      await js("document.querySelectorAll('.tab [role=tab]')[1].click()")
    }
    await wait("document.querySelector('.transcript')?.innerText.includes('GTK response')")
    await wait("document.querySelector('.transcript img.chat-thumbnail')?.naturalWidth>0")
    const decisions = await js(
      "Array.from(document.querySelectorAll('.transcript .chat-receipt'),el=>el.innerText)",
    )
    assert.equal(decisions.length, 4)
    assert.match(decisions[0], /Allow file changes[\s\S]*Deny$/)
    assert.match(decisions[1], /Allow once · Allowed automatically by an experimental option/)
    assert.match(decisions[2], /PowerShell[\s\S]*••••••/)
    assert.match(decisions[3], /Review pending change[\s\S]*Request closed/)
    await count('.chat-approval, .chat-receipt :is(input,button,textarea,select)', 0)
    await count('.chat-interrupted', 1)
    assert.equal(
      await js("document.querySelector('.chat-interrupted').innerText"),
      'Interrupted · 0s',
    )
    await count('[aria-label="Copy response"]', reopen ? 2 : 1)
    const { clipboard } = require('electron')
    const write = clipboard.writeText
    let value
    try {
      clipboard.writeText = (text) => {
        value = text
      }
      await click('Copy response')
      for (let i = 0; i < 40 && value === undefined; i++) await delay(25)
      assert.equal(value, 'GTK response')
    } finally {
      clipboard.writeText = write
    }
    await count('.chat-recovery button', 2)
    assert.doesNotMatch(await js("document.querySelector('.transcript').innerText"), /private/)
    console.log('Read-only approvals, interrupted request and secret masking passed')
    await capture('import-chat')
    if (reopen) {
      await count('.question', 2)
      await wait("document.querySelector('.transcript')?.innerText.includes('Later response')")
      console.log('Reopened the imported draft and thumbnail without resending a turn')
      for (const [i, text] of ['Retry with image received', 'Continuation received'].entries()) {
        await js("document.querySelectorAll('.chat-recovery button')[" + i + '].click()')
        await wait(
          "document.querySelector('.transcript').innerText.includes(" + JSON.stringify(text) + ')',
        )
        await count('.question', i + 3)
        await count('.chat-approval', 0)
        await count('.chat-receipt', 4)
      }
      await capture('import-retry')
      console.log(
        'Explicit retry retained the image and Continue sent only the GTK continuation text',
      )
      return
    }
    await count('.question', 1)
    assert.ok(state().spaces[0].team)
    assert.equal(Object.keys(state().pids).length, 1)
    await js(
      '{const f=document.querySelector(".compose textarea");Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,"value").set.call(f,"Later message");f.dispatchEvent(new Event("input",{bubbles:true}))}',
    )
    await click('Send')
    await wait("document.querySelector('.transcript')?.innerText.includes('Later response')")
    await count('.question', 2)
    await count('.reply', 2)
    await js("document.querySelectorAll('.tab [role=tab]')[0].click()")
    await count('.xterm', 1)
    await delay(500)
    const point = await js(
      "(()=>{const r=document.querySelector('.minimap').getBoundingClientRect();return {x:Math.round(r.x+5),y:Math.round(r.y+2)}})()",
    )
    for (const type of ['mouseMove', 'mouseDown', 'mouseUp'])
      wc.sendInputEvent({ type, ...point, button: 'left', clickCount: 1 })
    await delay(300)
    await wait(`(()=>{
      const canvas=document.querySelector('.minimap')
      const d=canvas.getContext('2d').getImageData(0,0,canvas.width,1).data
      for(let i=0;i<d.length;i+=4)if(d[i+3]===255&&d[i+1]>d[i]+25&&d[i+1]>d[i+2]+15)return true
      return false
    })()`)
    await capture('import-terminal')
    await js("document.querySelectorAll('.tab [role=tab]')[2].click()")
    await restoreEditor()
    console.log('GTK layout, native chat ID, thumbnail, resumed reply and draft recovery passed')
    return
  }
  if (process.env.FLOWMUX_TEST_HANDOFF === 'review')
    return require('./team-ui.cjs')({ js, wait, click, count })
  if (process.env.FLOWMUX_TEST_SWITCH)
    return require('./agent-switch-ui.cjs')({ js, wait, click, count, capture, state, connection })
  if (process.env.FLOWMUX_TEST_WORK && process.env.FLOWMUX_TEST_REOPEN)
    return require('./work-ui.cjs')({ js, wait, click, count, capture, connection })
  const restoredSplit =
    process.env.FLOWMUX_TEST_NATIVE &&
    ['restore', 'disabled'].includes(process.env.FLOWMUX_TEST_HANDOFF)
  await count('.xterm', restoredSplit ? 2 : 1)
  if (process.env.FLOWMUX_TEST_UPDATES)
    return require('./updates-ui.cjs')({ js, wait, click, count, capture })
  if (process.env.FLOWMUX_TEST_MENU_REFERENCE) {
    const frames = []
    for (const [name, selector, x, y, width, height, disabled] of [
      ['workspace', '.workspace.active', 95, 78, 200, 353, []],
      ['tab', '.tab.is-active', 319, 58, 156, 146, ['Move']],
      ['terminal', '.focused .screen', 420, 211, 183, 333, ['Fork session']],
    ]) {
      await js(
        'document.querySelector(' +
          JSON.stringify(selector) +
          ').dispatchEvent(new MouseEvent("contextmenu",{button:2,ctrlKey:true,bubbles:true,cancelable:true,clientX:' +
          x +
          ',clientY:' +
          y +
          '}))',
      )
      await count('dialog.menu', 1)
      assert.equal(await js("document.querySelectorAll('dialog.menu .highlight').length"), 0)
      await capture('reference-' + name)
      const frame = await js(`(()=>{
        const menu=document.querySelector('dialog.menu')
        const {width,height}=menu.getBoundingClientRect()
        return {width,height,disabled:[...menu.querySelectorAll('button:disabled')].map(b=>b.innerText),
          rows:[...menu.querySelectorAll('button')].map(b=>[b.innerText,b.offsetTop,b.offsetHeight]),
          color:getComputedStyle(menu).backgroundColor}
      })()`)
      console.log(name, JSON.stringify(frame))
      frames.push({ name, ...frame })
      assert.deepEqual(frame.disabled, disabled)
      assert.equal(frame.height, height)
      assert.equal(frame.width, width)
      await js(
        "document.activeElement.dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true,cancelable:true}))",
      )
      await wait("document.activeElement.matches('dialog.menu .highlight')")
      assert.equal(await js('document.activeElement.innerText'), frame.rows[1][0])
      if (name === 'workspace') {
        const before = state().pids
        await js(
          "Array.from(document.querySelectorAll('[role=menuitem]')).find(x=>x.innerText.trim()==='Close all workspaces').click()",
        )
        await wait("document.querySelector('dialog h2')?.innerText==='Close all workspaces?'")
        assert.equal(await js('document.activeElement.innerText'), 'Cancel')
        await js('document.activeElement.click()')
        await count('dialog', 0)
        await count('.workspace', 1)
        assert.deepEqual(state().pids, before)
        continue
      }
      await js("document.querySelector('dialog').dispatchEvent(new Event('cancel'))")
      await count('dialog', 0)
    }
    require('node:fs').writeFileSync(
      require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'menus.json'),
      JSON.stringify(frames),
    )
    return
  }
  await wait('document.activeElement.classList.contains("xterm-helper-textarea")')
  if (process.env.FLOWMUX_TEST_EXIT_DIALOG) {
    const id = Object.keys(state().pids)[0]
    const dialog = require('electron').dialog
    let report
    dialog.showMessageBox = async (_, details) => { report = details; return { response: 0 } }
    await js("window.flowmux.send({op:'input',id:" + JSON.stringify(id) + ",data:'echo retained-output\\r'})")
    await wait("document.querySelector('.xterm-rows')?.textContent.includes('retained-output')")
    process.kill(state().pids[id], 'SIGKILL')
    for (let i = 0; i < 100 && !state().exited?.[id]; i++) await delay(50)
    assert.equal(state().exited[id].signal, 9)
    assert.equal(report.defaultId, 0)
    assert.match(report.detail, /SIGKILL/)
    assert.match(await js("document.querySelector('.xterm-rows').textContent"), /retained-output/)
    return
  }
  if (process.env.FLOWMUX_TEST_TERMINAL)
    return require('./terminal-ui.cjs')({ win, js, post, wait, count, state, capture })
  if (process.env.FLOWMUX_TEST_AGENT_PICKER) {
    await click('Workspace creation options')
    await js("[...document.querySelectorAll('[role=menuitem]')].find(x=>x.innerText.trim()==='New Agent…').click()")
    await js("Array.from(document.querySelectorAll('dialog button')).find(b=>b.innerText.includes('Terminal')).click()")
    await wait("document.querySelector('#provider')?.value === 'codex'")
    assert.equal(await js("document.querySelector('#provider option[value=agy]').disabled"), true)
    assert.deepEqual(await js("Array.from(document.querySelectorAll('dialog input[type=checkbox]'), e=>e.checked)"), [true, false])
    await js("document.querySelectorAll('dialog input[type=checkbox]')[1].click()")
    await js("const p=document.querySelector('#provider'); p.value='claude'; p.dispatchEvent(new Event('change',{bubbles:true}))")
    await wait("!document.querySelectorAll('dialog input[type=checkbox]')[1].checked")
    return
  }
  if (process.env.FLOWMUX_TEST_OFFICE || process.env.FLOWMUX_TEST_RAIL || process.env.FLOWMUX_TEST_STREAM) {
    // A hidden BrowserWindow updates activeElement but Chromium suppresses
    // focusin/out. Exercise keyboard focus without stealing the user's focus.
    wc.debugger.attach('1.3')
    try {
      await wc.debugger.sendCommand('Emulation.setFocusEmulationEnabled', { enabled: true })
      assert.ok(await js('document.hasFocus()'))
      if (process.env.FLOWMUX_TEST_STREAM)
        return await require('./chat-stream.cjs')({ js, post, wait, count, capture })
      if (process.env.FLOWMUX_TEST_RAIL)
        return await require('./chat-navigation.cjs')({
          js,
          post,
          wait,
          click,
          count,
          capture,
          wc,
          win,
        })
      if (
        process.env.FLOWMUX_TEST_OFFICE === 'motion' ||
        process.env.FLOWMUX_TEST_OFFICE === 'events'
      )
        return await require('./office-motion.cjs')({ js, post, wait, count, click, capture, wc })
      return await require('./design.cjs')({ js, post, click, count, capture, wait, context })
    } finally {
      wc.debugger.detach()
    }
  }
  if (process.env.FLOWMUX_TEST_NAVIGATION)
    return require('./navigation-ui.cjs')({ wc, js, wait, count, click, state, post })
  if (process.env.FLOWMUX_TEST_GTK === '1')
    return require('./handoff-ui.cjs')({ js, wait, count, state, capture, click })
  if (process.env.FLOWMUX_TEST_UTF8) {
    const text =
      process.env.FLOWMUX_TEST_UTF8 === 'extended'
        ? '한글 입력 ████████ café 字 🐈 ₽ ◀ ❯ ✓ ▉ ▄ ┌'
        : '한글 입력 café 字'
    const line =
      process.platform === 'win32'
        ? `Write-Host ('FM'+'UTF8:'+'${text}')`
        : `printf 'FM%s:%s\\n' UTF8 '${text}'`
    await delay(process.platform === 'win32' ? 2500 : 900)
    await wc.insertText(line)
    wc.sendInputEvent({ type: 'keyDown', keyCode: 'Enter' })
    wc.sendInputEvent({ type: 'keyUp', keyCode: 'Enter' })
    await delay(process.platform === 'win32' ? 1200 : 600)
    await capture('utf8')
    await click('Search all terminals')
    await count('dialog.output', 1)
    await js(`{
      const field=document.querySelector('dialog.output input')
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,'FMUTF8:')
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    await count('.output-list button', 1)
    const result = await js("document.querySelector('.output-list button').innerText")
    assert(result.includes('FMUTF8:' + text), JSON.stringify(result))
    console.log('Electron text insertion, shell and terminal search preserved UTF-8')
    return
  }
  if (process.env.FLOWMUX_TEST_MOVE) {
    const key = (keyCode) => {
      wc.sendInputEvent({ type: 'keyDown', keyCode })
      if (keyCode === 'Enter') wc.sendInputEvent({ type: 'char', keyCode: '\r' })
      wc.sendInputEvent({ type: 'keyUp', keyCode })
    }
    const open = async () => {
      await context('.tab.is-active')
      await count('dialog.menu', 1)
    }
    await open()
    assert(
      await js(
        "Array.from(document.querySelectorAll('[role=menuitem]')).some(b=>b.disabled&&b.innerText==='Move')",
      ),
    )
    await key('Escape')
    await count('dialog', 0)
    for (let n = 2; n <= 11; n++) {
      await click('New workspace')
      await count('.workspace', n)
    }
    win.setSize(660, 510)
    await open()
    await key('End')
    await wait('document.activeElement.innerText.includes("Move")')
    await key('Right')
    await count('.menu-destinations button', 10)
    await wait('document.activeElement.innerText==="Back"')
    await key('End')
    await wait('document.activeElement.innerText.startsWith("10. ")')
    await wait(`(() => {
      const list=document.querySelector('.menu-destinations')
      const back=list.previousElementSibling.getBoundingClientRect()
      const box=list.getBoundingClientRect()
      const last=document.activeElement.getBoundingClientRect()
      return list.scrollTop>0 && box.height<=240 && back.top>=0 && back.bottom<=box.top &&
        document.querySelector('dialog.menu .highlight')===document.activeElement &&
        last.bottom<=box.bottom+1 && box.bottom<=innerHeight && box.right<=innerWidth
    })()`)
    await capture('move-scrolled')
    await key('Down')
    await wait('document.activeElement.innerText==="Back"')
    await key('Escape')
    await wait('document.activeElement.innerText.includes("Move")')
    await key('Right')
    await wait('document.querySelector(".menu-destinations")?.scrollTop===0')
    await key('Down')
    await wait('document.activeElement.innerText.startsWith("1. ")')
    await key('Enter')
    await count('dialog', 0)
    await count('.tab', 2)
    console.log('Move destinations, Back, scroll bounds, focus and keyboard move passed')
    return
  }
  if (process.env.FLOWMUX_TEST_FONTS)
    return require('./font-ui.cjs')({ win, js, click, count, wait, capture })
  if (process.env.FLOWMUX_TEST_CHAT_CLI)
    return require('./chat-cli-ui.cjs').run({ js, state, count })
  if (process.env.FLOWMUX_TEST_CHAT_ISOLATION)
    return require('./chat-isolation.cjs')({ js, state, count, wait, click })
  if (process.env.FLOWMUX_TEST_GITHUB)
    return require('./github-ui.cjs')({ js, state, click, count, wait, capture })
  if (process.env.FLOWMUX_TEST_SSH_PORTS)
    return require('./ssh-ports-ui.cjs')({
      win,
      js,
      wait,
      count,
      context,
      state,
      capture,
      connection,
    })
  if (process.env.FLOWMUX_TEST_SSH) {
    const local = await require('./ssh-loopback.cjs')(process.env.FLOWMUX_DESKTOP_PROFILE)
    try {
      await context('.workspace.active')
      await wait('document.querySelector("dialog")?.innerText.includes("New SSH Workspace")')
      await js(
        '[...document.querySelectorAll("[role=menuitem]")].find(x=>x.innerText.trim()==="New SSH Workspace").click()',
      )
      await count('dialog.ssh', 1)
      assert.equal(await js('document.activeElement.name'), 'host')
      await capture('ssh')
      const submit = async (fields) =>
        js(`{
        const form=document.querySelector("dialog.ssh form")
        for (const [name,value] of Object.entries(${JSON.stringify(fields)}))
          form.elements.namedItem(name)[name==="tmux"?"checked":"value"]=value
        form.requestSubmit()
      }`)
      await submit({ ...local.ssh, name: 'SSH test', port: 65536 })
      await count('dialog.ssh [role=alert]', 1)
      assert.equal(await js('document.activeElement.name'), 'port')
      await submit({ port: local.ssh.port })
      await count('dialog', 0)
      await count('.workspace', 2)
      const expectClient = async (n) => {
        for (let i = 0; i < 150 && local.attempts.length < n; i++) await delay(40)
        assert.equal(local.attempts.length, n)
        assert.match(local.attempts[n - 1].banner, /^SSH-2\.0-OpenSSH/)
      }
      const ssh = require('./ssh-cli.cjs')(connection)
      const expectStatus = async (expected) => {
        if (!ssh) return
        const status = await ssh('status', '--workspace', state().spaces[1].id)
        assert.equal(status.state, expected, JSON.stringify(status))
        assert.equal(!!status.error, expected === 'failed')
      }
      for (let n = 1; n <= 2; n++) {
        if (n === 2)
          await js(
            '[...document.querySelectorAll("button")].find(x=>x.innerText==="Reconnect").click()',
          )
        await expectClient(n)
        await expectStatus('connecting')
        local.attempts[n - 1].socket.destroy()
        await wait('document.body.innerText.includes("SSH disconnected · 127.0.0.1")')
        await expectStatus('failed')
        await count('.terminal .xterm', 1)
        await click('Search all terminals')
        await count('dialog.output', 1)
        await js(`{
          const field=document.querySelector('dialog.output input')
          Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,'Connection')
          field.dispatchEvent(new Event('input',{bubbles:true}))
        }`)
        await wait('/connection (closed|reset)/i.test(document.querySelector(".output-list")?.innerText)')
        await js('document.querySelector("dialog.output").dispatchEvent(new Event("cancel"))')
        await count('dialog', 0)
      }
      await click('Add tab')
      await expectClient(3)
      await expectStatus('connecting')
      await context('.tab.is-active')
      await wait(
        '[...document.querySelectorAll("[role=menuitem]")].some(x=>x.innerText.trim()==="Move" && x.disabled)',
      )
      await js('document.querySelector("dialog").dispatchEvent(new Event("cancel"))')
      await count('dialog', 0)
      await click('Split right')
      await expectClient(4)
      await count('.pane', 2)
      assert.equal(Object.keys(state().ssh).length, 3)
      await count('button[aria-label="Add chat"]:disabled', 2)
      await js(
        'document.querySelector(\'.focused .controls button[aria-label="Add chat"]\').click()',
      )
      await count('dialog', 0)
      await js("document.querySelector('.focused').style.maxWidth='236px'")
      await js('document.querySelector(\'.focused [aria-label="Pane actions"]\').click()')
      await count('dialog.menu [role=menuitem]:disabled', 1)
      assert.equal(
        await js("document.querySelector('dialog.menu button:disabled').innerText"),
        'Add Chat',
      )
      await capture('ssh-disabled-chat')
      await js("document.querySelector('dialog').dispatchEvent(new Event('cancel'))")
      await count('dialog', 0)
      for (const n of [2, 3]) {
        local.attempts[n].socket.destroy()
        const live = () => Object.keys(state().ssh).filter((id) => state().pids[id]).length
        for (let i = 0; i < 100 && live() !== 3 - n; i++) await delay(40)
        assert.equal(live(), 3 - n)
        await expectStatus(n === 2 ? 'connecting' : 'failed')
      }
      console.log('SSH dialog, validation, reconnect, tab inheritance, Move menu and split passed')
      return
    } finally {
      local.close()
    }
  }
  if (process.env.FLOWMUX_TEST_SESSIONS)
    return require('./sessions-ui.cjs')({ js, wait, click, count, capture, state, wc, post })
  if (process.env.FLOWMUX_TEST_FILES)
    return require('./file-menu.cjs')({ wc, js, wait, click, count, context, capture })
  if (process.env.FLOWMUX_TEST_REWIND || process.env.FLOWMUX_TEST_CLINE)
    return require('./provider-ui.cjs')({ js, wait, click, count, capture })
  if (process.env.FLOWMUX_TEST_LIMITS) {
    await click('Add chat')
    await wait("document.querySelectorAll('dialog #chat-effort option').length===3")
    await js(
      "{const s=document.querySelector('dialog #chat-effort');s.value='high';s.dispatchEvent(new Event('change',{bubbles:true}))}",
    )
    await wait("document.querySelector('dialog button.ok')?.disabled===false")
    await js("document.querySelector('dialog button.ok').click()")
    await count('.compose textarea', 1)
    await js(`{
      const field=document.querySelector('.compose textarea')
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,'Reach limit')
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    await wait(
      "[...document.querySelectorAll('button')].some(b=>b.innerText==='Send'&&!b.disabled)",
    )
    await js("[...document.querySelectorAll('button')].find(b=>b.innerText==='Send').click()")
    await wait("document.querySelector('.chat-limit')?.innerText.includes('limit is reached')")
    const schedule =
      "[...document.querySelectorAll('.chat-recovery button')].find(b=>b.innerText.startsWith('Continue at '))"
    await wait('!!' + schedule)
    await js(schedule + '.click()')
    const cancel =
      "[...document.querySelectorAll('.chat-recovery button')].find(b=>b.innerText==='Cancel scheduled continuation')"
    await wait('!!' + cancel)
    await js(cancel + '.click()')
    await wait('!!' + schedule)
    await js(schedule + '.click()')
    await wait("document.querySelector('.transcript')?.innerText.includes('Resumed after reset')")
    await count('.question', 2)
    await count('.chat-limit', 0)
    console.log('Codex quota warning, cancellation and one scheduled continuation passed')
    await wait("document.querySelector('.chat-time')?.innerText.startsWith('Took')")
    await js(`{
      const field=document.querySelector('.compose textarea')
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,'Rewind example')
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    await click('Send')
    const rewind = '[aria-label="Rewind to this message"]'
    await count(rewind, 2)
    const history = () =>
      JSON.parse(
        require('node:fs').readFileSync(
          require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'chat-history.json'),
          'utf8',
        ),
      )
    const original = history()['test-session']
    assert.equal(original.at(-1).body, 'Second response')
    await js(`document.querySelectorAll('${rewind}')[1].click()`)
    await count('dialog', 1)
    await js("document.querySelector('dialog .danger').click()")
    await wait("document.querySelector('.compose textarea')?.value==='Rewind example'")
    await count('.question', 1)
    await count('.reply', 1)
    assert.deepEqual(history()['test-session'], original)
    assert.equal(history()['cccccccc-aaaa-4444-8888-dddddddddddd'].length, 2)
    console.log(
      'Rewind restored the prompt and prior turn without changing or resubmitting the original',
    )
    await js(`document.querySelector('${rewind}').click()`)
    await wait("document.body.innerText.includes('Save or clear your draft')")
    await count('dialog', 0)
    await js(`{
      const field=document.querySelector('.compose textarea')
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,'')
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    await js(`document.querySelector('${rewind}').click()`)
    await count('dialog', 1)
    await js("document.querySelector('dialog .danger').click()")
    await wait(
      "document.querySelector('.compose textarea')?.value==='Continue from where you stopped.'",
    )
    await count('.question', 0)
    assert.deepEqual(history()['test-session'], original)
    return
  }
  if (process.env.FLOWMUX_TEST_ACP)
    return require('./acp-ui.cjs')({ js, wait, click, count, capture, connection })
  if (process.env.FLOWMUX_TEST_WORK)
    return require('./work-ui.cjs')({ js, wait, click, count, capture })
  if (process.env.FLOWMUX_TEST_SIDE) {
    await require('./side-ui.cjs')({ js, wait, click, count, capture })
    if (process.env.FLOWMUX_CAPTURE)
      require('node:fs').writeFileSync(
        require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'side-scenes.json'),
        JSON.stringify(dimensions),
      )
    return
  }
  if (process.env.FLOWMUX_TEST_UNLOAD)
    return require('./unload-ui.cjs')({ win, state, connection, js, wait, count, capture })
  if (process.env.FLOWMUX_TEST_BROWSER) {
    await require('./browser-ui.cjs')({
      win,
      post,
      state,
      connection,
      js,
      count,
      capture,
      context,
      wait,
      click,
    })
    if (process.env.FLOWMUX_CAPTURE)
      require('node:fs').writeFileSync(
        require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'browser-scenes.json'),
        JSON.stringify(dimensions, null, 2),
      )
    return
  }
  if (process.env.FLOWMUX_TEST_OPTIONS || process.env.FLOWMUX_TEST_SHORTCUTS) {
    const button = (name) => js(
      `Array.from(document.querySelectorAll('.options button')).find(b=>b.innerText.trim()===${JSON.stringify(name)}).click()`,
    )
    if (process.env.FLOWMUX_TEST_OPTIONS)
      return require('./options-ui.cjs')({ win, js, wait, count, click, post, paths, state, button })
    return require('./shortcuts-ui.cjs')({ wc, js, wait, count, click, post, paths, button })
  }
  if (process.env.FLOWMUX_TEST_PARITY)
    return require('./parity-ui.cjs')({ win, js, wait, count, post, state, capture })
  if (process.env.FLOWMUX_TEST_TEAM)
    return require('./team-ui.cjs')({ js, wait, click, count, connection, state, capture })
  if (process.env.FLOWMUX_TEST_NATIVE)
    return require('./native-ui.cjs')({ state, post, js, wait, count, context, capture, click, connection })
  if (process.env.FLOWMUX_TEST_FEATURES) {
    const renderFailures = []
    wc.on('console-message', ({ level, message }) => {
      if (
        level === 'error' &&
        /TypeError|_actualRenderOneSelection|Uncaught \(in promise\) Canceled/.test(message)
      )
        renderFailures.push(message)
    })
    await require('./features.cjs')({
      win,
      state,
      js,
      post,
      click,
      count,
      capture,
      wait,
      paths,
      connection,
    })
    assert.deepEqual(renderFailures, [])
    if (process.env.FLOWMUX_CAPTURE && !process.env.FLOWMUX_TEST_REOPEN)
      require('node:fs').writeFileSync(
        require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'features.json'),
        JSON.stringify(dimensions, null, 2),
      )
    return
  }
  await count('.workspace.active .ws-path', 1)
  assert.deepEqual(
    await js(`['aside','.workspace.active'].map((sel, i) => {
      const rect=document.querySelector(sel).getBoundingClientRect()
      return Math.round(i ? rect.height : rect.width)
    })`),
    [process.platform === 'darwin' ? 280 : 260, 71],
    'GTK sidebar and ungrouped workspace row',
  )
  if (process.platform === 'darwin') {
    // The window buttons end near 64 px. The title follows them and the actions come last.
    const header = await js(`(() => {
      const title = document.querySelector('aside header strong')
      return { title: Math.round(title.getBoundingClientRect().x), clipped: title.scrollWidth > title.clientWidth,
        first: Math.round(Math.min(...[...document.querySelectorAll('aside header > *')].map((e) => e.getBoundingClientRect().x))) }
    })()`)
    assert.ok(header.title === header.first && header.title >= 72 && !header.clipped, JSON.stringify(header))
  }
  assert.deepEqual(
    await js(`(() => {
      const screen = document.querySelector('.screen').getBoundingClientRect()
      const term = document.querySelector('.screen .xterm').getBoundingClientRect()
      return [term.left - screen.left, screen.right - term.right].map(Math.round)
    })()`),
    [6, 40],
    'Terminal gutters and minimap width must be applied once',
  )
  assert.equal(
    await js("getComputedStyle(document.querySelector('.tabbar')).borderTopColor"),
    'rgba(0, 0, 0, 0)',
    'A solo pane has no focus stripe',
  )
  assert.equal(await js("document.querySelector('.screen .xterm').getBoundingClientRect().top"), 83)
  await capture('startup')
  post({ confirmQuit: true })
  await wait("document.querySelector('dialog h2')?.innerText==='Quit Flowmux?'")
  assert.doesNotMatch(
    await js("document.querySelector('dialog').innerText"),
    /Keep running|Agents|Background/,
  )
  await js("document.querySelector('dialog').dispatchEvent(new Event('cancel'))")
  await count('dialog', 0)
  const closeAll = async () => {
    await context('.workspace.active')
    await js(
      "Array.from(document.querySelectorAll('[role=menuitem]')).find(x=>x.innerText.trim()==='Close all workspaces').click()",
    )
    await wait('document.querySelector("dialog")?.innerText.includes("Close all workspaces?")')
    await count('dialog .keep', 0)
  }
  await click('New workspace')
  await count('.workspace', 2)
  await closeAll()
  await js('document.querySelector("dialog .danger").click()')
  await count('.empty-workspaces', 1)
  assert.equal(state().spaces.length, 0)
  assert.deepEqual(state().pids, {})
  await click('New workspace')
  await count('.workspace', 1)
  await count('.focused .xterm', 1)
  assert.equal(Object.keys(state().pids).length, 1)
  console.log('Close all workspaces and reopen passed')
  await scrollTerminal()
  if (process.platform === 'darwin' && (await js(hasCanvas))) {
    // Animated truecolor text must not grow the glyph atlas without limit.
    // Every OS shares this code, but filling the atlas takes over a minute
    // with the software renderer of the Windows runners.
    const id = await js("document.querySelector('.tab.is-active').dataset.surface")
    await js(`{
      const create = document.createElement
      window.pages = []
      document.createElement = function (name, ...rest) {
        const el = create.call(this, name, ...rest)
        if (name === 'canvas') window.pages.push(el)
        return el
      }
      window.restoreCanvas = () => {
        document.createElement = create
        delete window.pages
        delete window.restoreCanvas
      }
      true
    }`)
    const print = (text) => post({ id, bytes: Buffer.from(text), fixture: 'rows' })
    let color = 0
    const largest = () => js('Math.max(0, ...window.pages.map((c) => c.width))')
    const cleared = () => js('window.pages.some((c) => c.width === 0)')
    while (!(await cleared())) {
      assert.ok((await largest()) < 4096, 'The glyph atlas must be cleared before it needs a 4096 px page')
      let text = '\x1b[H'
      for (let i = 0; i < 1500; i++) {
        const rgb = (color++ * 40503) & 0xffffff
        text += `\x1b[38;2;${128 | (rgb >> 16)};${128 | ((rgb >> 8) & 255)};${128 | (rgb & 255)}m${'MW@#'[i % 4]}`
      }
      print(text)
      await js('new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)))')
    }
    await js('window.restoreCanvas()')
    print('\x1b[0m\x1b[2J\x1b[H')
    console.log('Cleared the glyph atlas after', color, 'colored glyphs')
  }
  const testRemount = await js(hasCanvas)
  await require('./windows.cjs')(win, paths, post, capture, true)
  if (testRemount) {
    // A quiet remount can use the DOM until the first interactive scroll.
    await scrollTerminal()
    await wait(hasCanvas)
    console.log('Terminal accelerated on scroll after a window transfer')
  }
  // A display notification must not shrink the hidden 1280 × 820 reference scene.
  if (!win.isVisible()) require('electron').screen.emit('display-metrics-changed')
  await require('./design.cjs')({ js, post, click, count, capture, wait, context })
  if (testRemount) await scrollTerminal()
  // Hold the previous context so a garbage collection cannot mask a leak.
  const accelerated = await js(`(() => {
    const canvas = document.querySelector('.xterm-screen > canvas:not(.xterm-link-layer)')
    const gl = canvas?.getContext('webgl2')
    if (!gl?.getExtension('WEBGL_lose_context')) return false
    window.oldContext = gl
    return true
  })()`)
  await click('Add tab')
  await count('.tab', 2)
  const sibling = await js("document.querySelector('.tab:not(.is-active)').dataset.surface")
  post({ presence: sibling, name: 'Codex', process: true })
  await js(`document.querySelector('.tab.is-active [aria-label="Close tab"]').click()`)
  await wait("document.querySelector('dialog h2')?.innerText==='Close tab?'")
  await count('dialog .keep', 0)
  await js("document.querySelector('dialog').dispatchEvent(new Event('cancel'))")
  await count('dialog', 0)
  await count('.tab', 2)
  post({ presence: sibling, process: true })
  if (accelerated) {
    await wait('window.oldContext.isContextLost()')
    await js('delete window.oldContext')
    await scrollTerminal()
    await wait(
      "document.querySelector('.xterm-screen > canvas:not(.xterm-link-layer)')?.getContext('webgl2')?.isContextLost()===false",
    )
    console.log('Released inactive WebGL context and confirmed the next tab is accelerated')
  } else {
    await count('.xterm', 1)
    console.log('No WebGL context release extension in this run')
  }
  if (testRemount && process.platform === 'darwin') {
    await wait(hasCanvas)
    // A tab shown again draws with the DOM until it is used. Typing then
    // moves it to WebGL, which must not change the spacing or the size.
    const width = "document.querySelector('.xterm-screen').getBoundingClientRect().width"
    const active = "document.querySelector('.tab.is-active').dataset.surface"
    const other = "document.querySelector('.tab:not(.is-active) [role=tab]').click()"
    const fresh = await js(active)
    const accelerated = await js(width)
    await js(other)
    await wait(`${active}!==${JSON.stringify(fresh)}`)
    await js(other)
    await wait(`${active}===${JSON.stringify(fresh)}`)
    await delay(500)
    assert.equal(await js(hasCanvas), false, 'A quiet terminal shown again uses the DOM')
    assert.equal(await js(width), accelerated, 'Both renderers must use the same cell width')
    for (let i = 0; i < 3; i++) {
      post({ id: fresh, bytes: Buffer.from('\x1b[0m'), fixture: 'rows' })
      await delay(50)
    }
    await wait(hasCanvas)
    assert.equal(await js(width), accelerated, 'Typing must not change the letter spacing')
    console.log('Letter spacing stayed the same when typing moved the terminal to WebGL')
  }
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
  const focusedTab = '.tab.is-active [role=tab]'
  // Arrow keys belong to the input method while choosing a candidate.
  for (const input of [{ isComposing: true }, { keyCode: 229 }]) {
    const accepted = await js(`document.querySelector('${focusedTab}').dispatchEvent(
      new KeyboardEvent('keydown',{key:'Home',bubbles:true,cancelable:true,...${JSON.stringify(input)}}))`)
    assert.ok(accepted, 'tab navigation consumed an IME key')
  }
  await js("document.querySelector('.tab.is-active [role=tab]').focus()")
  await context(focusedTab)
  await count('dialog.menu', 1)
  await js("document.querySelector('dialog').dispatchEvent(new Event('cancel',{cancelable:true}))")
  await count('dialog', 0)
  assert.equal(
    await js("document.activeElement.matches('.tab.is-active [role=tab]')"),
    true,
    'Escape must restore focus to the previous tab button',
  )
  await context(focusedTab)
  await count('dialog.menu', 1)
  await js("window.dispatchEvent(new Event('blur'));window.dispatchEvent(new Event('focus'))")
  await js('new Promise(resolve=>setTimeout(()=>resolve(true),20))')
  await count('dialog.menu', 1)
  await js("window.dispatchEvent(new Event('blur'))")
  await count('dialog', 0)
  await count('.tab', 2)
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
  await js(
    "[...document.querySelectorAll('[role=menuitem]')].find(x=>x.innerText==='Close Pane').click()",
  )
  await wait('document.querySelector("dialog h2")?.innerText==="Close pane?"')
  await count('dialog .keep', 0)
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
      'New Agent…',
      'New workspace',
      'New SSH Workspace',
      'New Team Workspace',
      'Rename workspace…',
      'Change color…',
      'Close workspace',
      'Close all workspaces',
      'Show in folder',
      'Copy path',
    ],
  )
  await capture('workspace-menu')
  const enabledBeforeColor = await js(
    "Array.from(document.querySelectorAll('[role=menuitem]:enabled')).findIndex(x=>x.innerText.includes('Change color'))",
  )
  assert.ok(enabledBeforeColor >= 4)
  for (let i = 0; i < enabledBeforeColor; i++)
    await js(
      'document.querySelector("dialog").dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowDown",bubbles:true}))',
    )
  await wait('document.activeElement.innerText.includes("Change color")')
  await js('document.activeElement.click()')
  await count('dialog.color', 1)
  await js("document.querySelector('.swatches button:nth-child(3)').click()")
  await wait(
    'document.querySelector(".swatches button:nth-child(3)").getAttribute("aria-pressed")==="true"',
  )
  await capture('color')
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
  assert.equal(await js("document.querySelectorAll('.workspace').length"), 2)
  await count('dialog .keep', 0)
  await capture('confirm')
  await js('document.querySelector(".actions button").click()')
  await count('dialog', 0)
  await count('.workspace', 2)
  await closeAll()
  await js('document.querySelector("dialog").dispatchEvent(new Event("cancel"))')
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
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'p',ctrlKey:flowmux.platform!=='darwin',metaKey:flowmux.platform==='darwin',shiftKey:true,bubbles:true}))",
  )
  await count('dialog.palette', 1)
  await wait("document.activeElement.nodeName==='INPUT'")
  await js('document.querySelector("dialog").dispatchEvent(new Event("cancel"))')
  await count('dialog', 0)
  const cancel = async () => {
    await js(
      'document.querySelector("dialog").dispatchEvent(new Event("cancel",{cancelable:true}))',
    )
    await count('dialog', 0)
  }
  const press = async (key) =>
    js(
      'document.activeElement.dispatchEvent(new KeyboardEvent("keydown",{key:' +
        JSON.stringify(key) +
        ',cancelable:true,bubbles:true}))',
    )
  const items = () =>
    js("Array.from(document.querySelectorAll('[role=menuitem]'),b=>b.firstChild.textContent)")
  const pick = async (text) =>
    js(
      "Array.from(document.querySelectorAll('dialog button')).find(b=>b.firstChild.textContent===" +
        JSON.stringify(text) +
        ').click()',
    )
  // Terminal menus must target the pane directly beneath the pointer.
  const enterText = async (selector, value) =>
    js(`{
    const field=document.querySelector(${JSON.stringify(selector)})
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,${JSON.stringify(value)})
    field.dispatchEvent(new Event('input',{bubbles:true}))
  }`)
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'f',ctrlKey:true,shiftKey:true,bubbles:true}))",
  )
  await count('.find-bar', 1)
  await enterText('.find-bar input', '[')
  await js('document.querySelector(\'.find-bar button[title="Regular expression"]\').click()')
  await wait('document.querySelector(".find-bar input").getAttribute("aria-invalid")==="true"')
  await click('Close search (Esc)')
  await count('.find-bar', 0)
  await context('.focused .screen')
  await count('[role=menuitem]', 9)
  assert.deepEqual(await items(), [
    'Copy',
    'Paste',
    'Fork session',
    'View session flow',
    'Split Right',
    'Split Down',
    'Copy path',
    'Copy session ID',
    'Close Pane',
  ])
  await cancel()
  await context('.tab')
  await count('[role=menuitem]', 4)
  await press('End')
  await wait('document.activeElement.innerText.includes("Move")')
  await press('ArrowRight')
  await count('[role=menuitem]', 2)
  assert.match((await items())[1], /^1\. /)
  await wait('document.activeElement.innerText==="Back"')
  await press('ArrowLeft')
  await wait('document.activeElement.innerText.includes("Move")')
  await cancel()
  // Exercise real xterm OSC parsing, the original Rust title detector and
  // the in-window UI without starting external agents.
  const ids = await js("Array.from(document.querySelectorAll('.tab'),t=>t.dataset.surface)")
  assert.equal(new Set(ids).size, 4)
  const vt = (id, text) => post({ id, bytes: Buffer.from(text), fixture: 'rows' })
  // Use the detached tab, whose contents won't be repainted by a shell resize.
  const wrapped = 'Flowmux ' + '한글 🌊 '.repeat(70) + '시험 기록 310582'
  vt(ids[0], '\r\n' + wrapped + '\r\n')
  await click('Search all terminals')
  await count('dialog.output', 1)
  await enterText('dialog.output input', wrapped)
  await count('.output-list button', 1)
  vt(ids[0], '\x1b[2J\x1b[3J\x1b[H')
  await delay(120)
  await js("document.querySelector('.output-list button').click()")
  await wait(
    "document.querySelector('dialog.output [role=status]').innerText.includes('no longer searchable')",
  )
  vt(ids[0], '\r\n' + wrapped + '\r\n')
  await click('Search current output again')
  await count('.output-list button', 1)
  await js("document.querySelector('.output-list button').click()")
  await wait(
    "document.querySelector('.focused .tab.is-active').dataset.surface===" + JSON.stringify(ids[0]),
  )
  await count('dialog', 0)
  // Keep the Unix shells in a foreground read while the fixture is active.
  // Otherwise readline can redraw PS1 (including an OSC title) on each
  // SIGWINCH and remove an agent halfway through a layout capture.
  const shellLine = (id, line) =>
    js('window.flowmux.send(' + JSON.stringify({ op: 'input', id, data: line + '\r' }) + ')')
  const titles = ['codex working', 'claude needs input']
  for (const [i, title] of titles.entries()) {
    if (process.platform === 'win32') vt(ids[i], '\x1b]2;' + title + '\x07')
    else await shellLine(ids[i], "printf '\\033]2;" + title + "\\007'; read -r flowmux_fixture")
  }
  const checkAgents = async () => {
    await count('.agent-entry', 2)
    assert.deepEqual(
      await js(
        "Array.from(document.querySelectorAll('.agent-entry strong'),e=>e.innerText).sort()",
      ),
      ['claude', 'codex'],
    )
  }
  await checkAgents()
  if (process.platform === 'darwin') {
    // Both the visible row and the accessible text must advance together.
    await count('.agent-entry time', 2)
    await wait(`[...document.querySelectorAll('.agent-entry time')].every(clock => {
      const label = clock.innerText
      const seconds = parseInt(label)
      const row = getComputedStyle(clock, '::before')
      return seconds > 0 && clock.dataset.seconds?.split('\\n')[seconds] === label &&
        row.content !== 'none' && new DOMMatrix(row.transform).m42 === -seconds * clock.offsetHeight
    })`)
  }
  const hover = require('./hover.cjs')
  const agentTools = await js("Array.from(document.querySelectorAll('.agents .row .tool'), b=>b.getAttribute('aria-label'))")
  assert.equal(agentTools.length, process.platform === 'win32' ? 3 : 4)
  for (const label of agentTools)
    await hover(wc, js, wait, '.agents [aria-label="' + label + '"]',
      label === 'AgentOffice' ? 'AgentOffice (Ctrl+Alt+O)' : label)
  // A recognized terminal title must not start a Windows chat CLI to fetch quotas.
  if (process.platform === 'win32') await count('.usage-strip', 0)
  await wait("document.querySelector('.agent-entry strong').innerText==='claude'")
  await click('Sort: input, failures, results, then activity')
  await wait("document.querySelector('.agent-entry strong').innerText==='codex'")
  await hover(wc, js, wait, '.agents [aria-label="Sort: workspace order"]', 'Sort: workspace order')
  await js("document.querySelector('.agent-entry').click()")
  await wait(
    "document.querySelector('.focused .tab.is-active').dataset.surface===" + JSON.stringify(ids[0]),
  )
  await click('Agents bar')
  await count('.agents-bar .agent-entry', 2)
  await count('.agents', 0)
  await click('Agents bar')
  await checkAgents()
  await count('.agents .agent-entry', 2)
  // A title alone is not proof of a session. Never copy an inferred ID
  // without showing the exact value and getting an explicit response.
  const statusId = 'abcdef00-aaaa-4444-8888-000000000001'
  const { ipcMain } = require('electron')
  const listeners = ipcMain.listeners('desktop:copy')
  const copied = []
  const observe = (_e, text) => copied.push(text)
  for (const handler of listeners) ipcMain.off('desktop:copy', handler)
  ipcMain.on('desktop:copy', observe)
  try {
    const copyId = async (selector = '.focused .screen') => {
      await context(selector)
      await count('dialog.menu', 1)
      await pick('Copy session ID')
    }
    await copyId()
    await wait("document.querySelector('[role=alert]')?.innerText.includes('Run /status')")
    const fs = require('node:fs')
    const path = require('node:path')
    const home = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, '.codex')
    const dir = path.join(home, 'sessions', '2026', '12', '26')
    fs.mkdirSync(dir, { recursive: true })
    const name = '한글 세션 찾기'
    const addSession = (id, cwd) => {
      const meta = { type: 'session_meta', payload: { id, cwd, source: 'vscode' } }
      fs.writeFileSync(path.join(dir, id + '.jsonl'), JSON.stringify(meta) + '\n')
      fs.appendFileSync(path.join(home, 'session_index.jsonl'), JSON.stringify({ id, thread_name: name }) + '\n')
    }
    const cwd = paths.get(ids[0])
    addSession(statusId, cwd)
    addSession(statusId.slice(0, -1) + '2', home)
    vt(ids[0], '\x1b]2;' + name + ' | project\x07')
    await wait("document.querySelector('.focused .tab.is-active').innerText.includes('한글 세션 찾기')")
    post({ presence: ids[0], process: true, name: 'codex', status: 'idle' })
    await checkAgents()
    await copyId('.focused .tab.is-active')
    await count('dialog.alert', 1)
    assert.ok(await js('document.querySelector("dialog").innerText.includes(' + JSON.stringify(statusId) + ')'))
    assert.deepEqual(copied, [])
    await pick('Copy matching ID')
    await count('dialog', 0)
    assert.deepEqual(copied.splice(0), [statusId])
    await wait("document.querySelector('[role=alert]')?.innerText.includes('Copied session ID')")
    addSession(statusId.slice(0, -1) + '3', cwd)
    await copyId()
    await wait("document.querySelector('[role=alert]')?.innerText.includes('Run /status')")
    assert.deepEqual(copied, [])
    const card = ['Model: GPT', 'Directory: /work', 'Session: ' + statusId]
    if (process.platform === 'win32') {
      // A title change does not guarantee that ConPTY has repainted the card.
      await shellLine(
        ids[0],
        "Clear-Host; Write-Output '" +
          card.join("','") +
          "'; $Host.UI.RawUI.WindowTitle='codex working · status ready'",
      )
    } else vt(ids[0], '\r\n' + card.join('\r\n') + '\r\n')
    // Read the actual viewport, including a UUID wrapped across terminal rows.
    let visible = false
    const seen = (_e, m) => {
      if (m.op === 'terminalResult' && m.request === 'status-card')
        visible = m.text?.replaceAll('\n', '').includes(card.join(''))
    }
    ipcMain.on('desktop:command', seen)
    try {
      for (let n = 0; !visible && n < 120; n++) {
        post({ terminal: { id: ids[0], request: 'status-card' } })
        await delay(50)
      }
      assert.ok(visible, 'The Codex status card reached the visible terminal grid')
    } finally {
      ipcMain.off('desktop:command', seen)
    }
    await copyId()
    await count('dialog.alert', 1)
    assert.ok(
      await js(
        'document.querySelector("dialog").innerText.includes(' + JSON.stringify(statusId) + ')',
      ),
    )
    await capture('codex-status-copy')
    await cancel()
    assert.deepEqual(copied, [])
    await copyId()
    await count('dialog.alert', 1)
    await pick('Copy displayed ID')
    await count('dialog', 0)
    assert.deepEqual(copied, [statusId])
    console.log('Visible Codex status offered a specific ID and copied it only after confirmation')
  } finally {
    ipcMain.off('desktop:copy', observe)
    for (const handler of listeners) ipcMain.on('desktop:copy', handler)
  }
  vt(ids[1], '\x1b]9;테스트 알림\x07')
  await count('.notice-dot', 1)
  await click('Notifications')
  await count('.notice-list .notice-open', 1)
  await wait("document.querySelector('.notice-list').innerText.includes('테스트 알림')")
  await capture('notifications')
  await js("document.querySelector('.filters button:last-child').click()")
  await pick('Mark all read')
  await count('.notice-dot', 0)
  await count('.notice-list .notice-open', 0)
  await wait("document.querySelector('.notice-list').innerText.includes('No notifications match')")
  await js("document.querySelector('.filters button:first-child').click()")
  await count('.notice-list .notice-open', 1)
  await click('Notification actions')
  await pick('Delete read notifications')
  await count('.notice-list .notice-open', 0)
  await cancel()
  // `flowmux notifications list` right after a notice must include it, also before the next render.
  const listed = []
  const reply = (_, m) => m.op === 'noticesResult' && listed.push(m.value.notifications?.unread_count)
  ipcMain.on('desktop:command', reply)
  try {
    for (let i = 1; i <= 8; i++) {
      post({ notice: ids[1], message: 'Notice ' + i, detail: { title: 'Notice ' + i, body: '', level: 'info' } })
      post({ notices: { request: 'live-' + i, verb: 'notifications_list', unread_only: true } })
    }
    post({ notices: { request: 'live-clear', verb: 'notifications_clear' } })
    for (let i = 0; listed.length < 9 && i < 100; i++) await new Promise((done) => setTimeout(done, 20))
    assert.deepEqual(listed.slice(0, 8), [1, 2, 3, 4, 5, 6, 7, 8])
  } finally {
    ipcMain.off('desktop:command', reply)
  }
  await count('.notice-dot', 0)
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'p',ctrlKey:flowmux.platform!=='darwin',metaKey:flowmux.platform==='darwin',shiftKey:true,bubbles:true}))",
  )
  await count('dialog.palette', 1)
  await wait("document.querySelector('dialog.palette').innerText.includes('Tab: ')")
  await capture('palette')
  await enterText('dialog.palette input', 'toggle-usage-popover')
  await wait("document.querySelector('dialog.palette .choices button')?.innerText.includes('Toggle AI usage')")
  await enterText('dialog.palette input', 'rename tab')
  await press('Enter')
  await count('dialog.edit', 1)
  await wait("document.querySelector('dialog.edit').innerText.includes('Rename tab')")
  await enterText('dialog.edit input', 'Palette tab')
  await js("document.querySelector('dialog.edit form').requestSubmit()")
  await wait("document.querySelector('.focused .tab.is-active').innerText.includes('Palette tab')")
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'p',ctrlKey:flowmux.platform!=='darwin',metaKey:flowmux.platform==='darwin',shiftKey:true,bubbles:true}))",
  )
  await wait("document.querySelector('dialog.palette .choices button')?.innerText==='Rename tab'")
  await cancel()
  // Drag a live tab into a new pane and preserve the session identifier.
  const drag = async (event, from, to, x, y) =>
    js(
      '(' +
        ((event, from, to, x, y) => {
          const src = document.querySelector(from),
            target = document.querySelector(to)
          if (event === 'dragover') {
            window.dragTransfer = new DataTransfer()
            src.dispatchEvent(
              new DragEvent('dragstart', { bubbles: true, dataTransfer: window.dragTransfer }),
            )
          }
          const r = target.getBoundingClientRect()
          target.dispatchEvent(
            new DragEvent(event, {
              bubbles: true,
              cancelable: true,
              dataTransfer: window.dragTransfer,
              clientX: r.x + r.width * x,
              clientY: r.y + r.height * y,
            }),
          )
          if (event === 'drop')
            src.dispatchEvent(
              new DragEvent('dragend', { bubbles: true, dataTransfer: window.dragTransfer }),
            )
        }).toString() +
        ')(...' +
        JSON.stringify([event, from, to, x, y]) +
        ')',
    )
  const target = '.vertical>.pane'
  const from = '.tab[data-surface="' + ids[1] + '"]'
  await drag('dragover', from, target, 0.2, 0.85)
  await count('[data-drop=horizontal] .drop-zone', 1)
  await capture('drag')
  await count('[data-drop=horizontal] .drop-zone', 1)
  await drag('drop', from, target, 0.2, 0.85)
  await count('.pane', 4)
  await count('.drop-zone', 0)
  await wait(
    "document.querySelector('.focused .tab.is-active').dataset.surface===" + JSON.stringify(ids[1]),
  )
  await wait('document.activeElement.classList.contains("xterm-helper-textarea")')
  await context('.focused .tab')
  await count('[role=menuitem]', 4)
  await checkAgents()
  await capture('agents')
  await pick('Move')
  await count('[role=menuitem]', 2)
  await js("document.querySelectorAll('[role=menuitem]')[1].click()")
  await count('.pane', 1)
  await count('.tab', 2)
  assert.equal(await js("document.querySelector('.tab.is-active').dataset.surface"), ids[1])
  await js("document.querySelectorAll('.ws-target')[1].click()")
  await count('.pane', 3)
  win.setSize(660, 610)
  await wait("document.querySelector('.pane').clientWidth<=245")
  await click('Pane actions')
  await count('[role=menuitem]', 8)
  assert.deepEqual(await items(), [
    'Toggle Pane Zoom',
    'Split Right',
    'Split Down',
    'Add Tab',
    'Add Chat',
    'Add Browser Tab',
    'Code Review',
    'Close Pane',
  ])
  await wait('document.querySelector("dialog").getBoundingClientRect().right<=innerWidth')
  await checkAgents()
  await capture('compact')
  await cancel()
  await count('dialog', 0)
  await click('Options')
  await count('.opt-fields', 1)
  await js(
    "document.querySelector('input[name=cursor_blink_interval_ms]').scrollIntoView({block:'end'})",
  )
  assert(
    await js(`['.opt-header','.opt-fields','.options>.option-buttons'].every(selector=>{
    const element=document.querySelector(selector)
    return element.scrollWidth<=element.clientWidth&&element.getBoundingClientRect().bottom<=innerHeight
  })`),
  )
  await hover(wc, js, wait, '.opt-nav button', 'General')
  await capture('compact-preferences')
  {
    // Text fields in the app get the native edit menu.
    const contextMenu = require('../context-menu.cjs')
    const before = contextMenu.last()
    const [x, y] = await js(
      "(r=>[Math.round(r.x+r.width/2),Math.round(r.y+r.height/2)])(document.querySelector('input[name=cursor_blink_interval_ms]').getBoundingClientRect())",
    )
    for (const type of ['mouseDown', 'mouseUp'])
      wc.sendInputEvent({ type, x, y, button: 'right', clickCount: 1 })
    await wait('true')
    for (let i = 0; contextMenu.last() === before; i++) {
      assert(i < 100, 'No edit menu for a preference field')
      await new Promise((resolve) => setTimeout(resolve, 50))
    }
    assert.deepEqual(contextMenu.last().labels, [
      ['Undo', 'Redo'],
      ['Cut', 'Copy', 'Paste', 'Select All'],
    ])
    await count('.opt-fields', 1)
  }
  await cancel()
  await count('dialog', 0)
  post({ presence: ids[0], process: true })
  for (const id of ids.slice(0, 2)) {
    if (process.platform !== 'win32') await shellLine(id, '')
    vt(id, '\x1b]2;Shell\x07')
  }
  await count('.agents', 0)
  if (process.platform !== 'win32') {
    // A program that uses the mouse, such as Claude Code, must not replace the pane menu.
    const contextMenu = require('../context-menu.cjs')
    const before = contextMenu.last()
    vt(ids[0], '\x1b[?1000h\x1b[?1006h')
    await wait("document.querySelector('.focused .xterm')?.classList.contains('enable-mouse-events')")
    await js(`{
      window.mousePresses = 0
      document.querySelector('.focused .xterm').addEventListener('mousedown', () => window.mousePresses++)
    }`)
    const [x, y] = await js(
      "(r=>[Math.round(r.x+r.width/2),Math.round(r.y+r.height/2)])(document.querySelector('.focused .xterm-screen').getBoundingClientRect())",
    )
    for (const type of ['mouseDown', 'mouseUp'])
      wc.sendInputEvent({ type, x, y, button: 'right', clickCount: 1 })
    await count('dialog.menu', 1)
    assert.ok((await items()).includes('Copy session ID'))
    assert.equal(await js('window.mousePresses'), 0, 'The program also received the right click')
    assert.equal(contextMenu.last(), before, 'The edit menu opened too')
    await cancel()
    await count('dialog', 0)
    vt(ids[0], '\x1b[?1000l\x1b[?1006l')
  }
  await context('.focused .screen')
  await count('[role=menuitem]', 9)
  await pick('Copy session ID')
  await wait('document.querySelector("[role=alert]")?.innerText==="No agent"')
  await count('dialog', 0)
  // Icons stay centered in their buttons; layout classes must not reach them.
  assert.deepEqual(
    await js(`[...document.querySelectorAll('button')].filter(b=>!b.innerText.trim()&&b.querySelector(':scope>svg')&&b.offsetWidth).map(b=>{
      const r=b.getBoundingClientRect(),q=b.querySelector('svg').getBoundingClientRect()
      return [b.getAttribute('aria-label'),Math.round(q.x+q.width/2-r.x-r.width/2),Math.round(q.y+q.height/2-r.y-r.height/2)]
    }).filter(([,x,y])=>Math.abs(x)>1||Math.abs(y)>1)`),
    [],
  )
  const creation = [
    'New Agent…',
    'New workspace',
    'New SSH Workspace',
    'New Team Workspace',
  ]
  await click('Workspace creation options')
  assert.deepEqual(await items(), creation)
  await cancel()
  await context('.workspaces')
  assert.deepEqual(await items(), creation)
  await cancel()
  await context('.workspace')
  // Workspace rows add their own actions after the creation items, as in GTK.
  assert.ok((await items()).includes('Rename workspace…'))
  await cancel()
  await require('./windows.cjs')(win, paths, post, capture)
  // New Agent > Chat from the workspace creation menu opens a workspace with
  // only the chat (GTK's New Chat).
  const send = (message) => js('window.flowmux.send(' + JSON.stringify(message) + ')')
  const before = await js("document.querySelectorAll('.workspace').length")
  const origin = await js("document.querySelector('.workspace.active').dataset.workspace")
  await js(`{const el=document.querySelector('.workspaces'),r=el.getBoundingClientRect()
    el.dispatchEvent(new MouseEvent('contextmenu',{bubbles:true,clientX:r.x+r.width/2,clientY:r.bottom-4}))}`)
  await wait(
    "[...document.querySelectorAll('[role=menuitem]')].some(x=>x.innerText.trim()==='New Agent…')",
  )
  await js(
    "[...document.querySelectorAll('[role=menuitem]')].find(x=>x.innerText.trim()==='New Agent…').click()",
  )
  await wait("document.querySelector('dialog p')?.innerText.includes('in a new workspace')")
  // Chat is the default response, as in GTK's new_agent.rs.
  assert.equal(await js('document.activeElement.innerText'), 'Chat')
  await js("[...document.querySelectorAll('dialog button')].find(b=>b.innerText==='Chat').click()")
  await wait("document.querySelector('dialog h2')?.innerText==='New Chat'")
  await wait("document.querySelectorAll('dialog #chat-effort option').length===3")
  await js(`{const s=document.querySelector('#chat-effort')
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype,'value').set.call(s,'low')
    s.dispatchEvent(new Event('change',{bubbles:true}))}`)
  await wait("document.querySelector('dialog button.ok')?.disabled===false")
  await js("document.querySelector('dialog button.ok').click()")
  await count('.workspace', before + 1)
  await count('.pane', 1)
  await count('.focused .tab', 1)
  await wait("document.querySelector('.focused .compose textarea')!=null")
  await send({
    op: 'closeWorkspace',
    workspace: await js("document.querySelector('.workspace.active').dataset.workspace"),
  })
  await count('.workspace', before)
  await send({ op: 'select', workspace: origin })
  await wait(
    `document.querySelector('.workspace.active')?.dataset.workspace===${JSON.stringify(origin)}`,
  )
  {
    // Killing a real PTY must close just its workspace on every platform.
    const known = new Set(Object.keys(state().pids))
    await click('New workspace')
    await count('.workspace', before + 1)
    let id
    for (let n = 0; n < 100 && !id; n++) {
      id = Object.keys(state().pids).find((x) => !known.has(x))
      if (!id) await new Promise((r) => setTimeout(r, 50))
    }
    assert.ok(id)
    const dialog = require('electron').dialog
    const original = dialog.showMessageBox
    const pid = state().pids[id]
    let report
    dialog.showMessageBox = async (_, details) => { report = details; return { response: 1 } }
    try {
      process.kill(pid, 'SIGKILL')
      await count('.workspace', before)
      if (process.platform !== 'win32') {
        assert.deepEqual(report.buttons, ['Keep tab', 'Close tab'])
        assert.match(report.detail, new RegExp('PID ' + pid + ' .*SIGKILL'))
      }
    } finally { dialog.showMessageBox = original }
    await count('dialog', 0)
    assert.ok(!state().pids[id])
    for (const tab of known) assert.ok(state().pids[tab])
    await send({ op: 'select', workspace: origin })
  }
  if (process.env.FLOWMUX_CAPTURE)
    require('node:fs').writeFileSync(
      require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'bounds.json'),
      JSON.stringify(dimensions, null, 2),
    )
  console.log('Phase 2 menus, session routing, drag zones, OSC, filters and narrow layout passed')
  console.log('Live desktop integration passed')
}
