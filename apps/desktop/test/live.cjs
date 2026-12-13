// SPDX-License-Identifier: GPL-3.0-or-later
// Integration harness for an isolated app window, never an existing session.
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async (win, paths, post, state, connection) => {
  const wc = win.webContents
  const dimensions = {}
  const capture = async (label, wc = win.webContents) => {
    if (!process.env.FLOWMUX_CAPTURE) return
    await wc.executeJavaScript('document.fonts.ready.then(()=>true)')
    await delay(580)
    dimensions[label] =
      await wc.executeJavaScript(`['aside','.tabbar','.controls','.tab.is-active','.agents','dialog','.inbox','.drop-zone','.ws-target','.agent-entry','.choices','.focused .tab.is-active','.empty-workspaces','.workspace.active','.ws-agent','.agent-label','.agent-desc','aside nav','.workspace:nth-child(2)','.workspace:nth-child(3)','.workspace:nth-child(4)','.ws-agent .path','.agents>.row','.screen','.project-panel','.editor:not([style*="none"])','.review-notes','.opt-fields','.opt-header','input[name=cursor_blink_interval_ms]','.key-list','.option-modal','.option-modal .option-modal','.compose','.mention-menu','.suggest-header','.mention-menu [aria-selected=true]','.suggest-name','.suggest-description','.suggest-hint','.flow-strip','.md-actions','.web-pane form','.blank-page img','.page-still','.bookmark-entry','.download-row','.download-file','.download-list','.chat-approval','.page-dialog h2','.page-dialog p','.page-dialog input','.page-dialog .actions','.page-dialog button','.page-dialog button[type=submit]','.browser-task-bar','.browser-detail','.browser-result','.pane:has(.web-pane) .tab.is-active'].map(selector=>{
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
    await wait(q + '!=null')
    await js(q + '.click()')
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
  if (process.env.FLOWMUX_TEST_IMPORT) {
    await wait("document.querySelector('.transcript')?.innerText.includes('GTK response')")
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
    console.log('GTK layout, native chat ID, visible transcript and resumed reply passed')
    return
  }
  if (process.env.FLOWMUX_TEST_HANDOFF === 'review')
    return require('./team-ui.cjs')({ js, wait, click, count })
  await count('.xterm', 1)
  await wait('document.activeElement.classList.contains("xterm-helper-textarea")')
  if (process.env.FLOWMUX_TEST_SIDE) {
    await require('./side-ui.cjs')({ js, wait, click, count, capture })
    if (process.env.FLOWMUX_CAPTURE)
      require('node:fs').writeFileSync(
        require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'side-scenes.json'),
        JSON.stringify(dimensions),
      )
    return
  }
  if (process.env.FLOWMUX_TEST_BROWSER) {
    await require('./browser-ui.cjs')({ win, state, connection, js, count, capture, context })
    if (process.env.FLOWMUX_CAPTURE)
      require('node:fs').writeFileSync(
        require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'browser-scenes.json'),
        JSON.stringify(dimensions, null, 2),
      )
    return
  }
  if (process.env.FLOWMUX_TEST_TEAM) return require('./team-ui.cjs')({ js, wait, click, count })
  if (process.env.FLOWMUX_TEST_NATIVE)
    return require('./native-ui.cjs')({ js, wait, count, context, capture, click, connection })
  if (process.env.FLOWMUX_TEST_FEATURES) {
    const renderFailures = []
    wc.on('console-message', ({ level, message }) => {
      if (level === 'error' && /TypeError|_actualRenderOneSelection/.test(message))
        renderFailures.push(message)
    })
    await require('./features.cjs')({
      win,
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
  await capture('startup')
  await require('./windows.cjs')(win, paths, post, capture, true)
  await require('./design.cjs')({ js, post, click, count, capture, wait })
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
  if (accelerated) {
    await wait('window.oldContext.isContextLost()')
    await js('delete window.oldContext')
    await wait(
      "document.querySelector('.xterm-screen > canvas:not(.xterm-link-layer)')?.getContext('webgl2')?.isContextLost()===false",
    )
    console.log('Released inactive WebGL context and confirmed the next tab is accelerated')
  } else {
    await count('.xterm', 1)
    console.log('No WebGL context release extension in this run')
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
      'New workspace',
      'New SSH Workspace',
      'New Agent…',
      'New Team Workspace',
      'Change tab name',
      'Change color…',
      'Close tab',
      'Close all tabs',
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
  vt(ids[0], '\r\nFlowmux 시험 기록 310582\r\n')
  await click('Search all terminals')
  await count('dialog.output', 1)
  await enterText('dialog.output input', '시험 기록 310582')
  await count('.output-list button', 1)
  vt(ids[0], '\x1b[2J\x1b[3J\x1b[H')
  await delay(120)
  await js("document.querySelector('.output-list button').click()")
  await wait(
    "document.querySelector('dialog.output [role=status]').innerText.includes('no longer searchable')",
  )
  vt(ids[0], '\r\nFlowmux 시험 기록 310582\r\n')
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
  await wait("document.querySelector('.agent-entry strong').innerText==='claude'")
  await click('Sort: input, failures, results, then activity')
  await wait("document.querySelector('.agent-entry strong').innerText==='codex'")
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
  vt(ids[1], '\x1b]9;테스트 알림\x07')
  await count('.notice-dot', 1)
  await click('Notifications')
  await count('.notice-list button', 1)
  await wait("document.querySelector('.notice-list').innerText.includes('테스트 알림')")
  await capture('notifications')
  await js("document.querySelector('.filters button:last-child').click()")
  await pick('Mark all read')
  await count('.notice-dot', 0)
  await count('.notice-list button', 0)
  await wait("document.querySelector('.notice-list').innerText.includes('No notifications match')")
  await js("document.querySelector('.filters button:first-child').click()")
  await count('.notice-list button', 1)
  await click('Notification actions')
  await pick('Delete read notifications')
  await count('.notice-list button', 0)
  await cancel()
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'p',ctrlKey:flowmux.platform!=='darwin',metaKey:flowmux.platform==='darwin',shiftKey:true,bubbles:true}))",
  )
  await count('dialog.palette', 1)
  await wait("document.querySelector('dialog.palette').innerText.includes('Tab: ')")
  await capture('palette')
  await enterText('dialog.palette input', 'rename tab')
  await press('Enter')
  await count('dialog.edit', 1)
  await cancel()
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
  await capture('compact-preferences')
  await cancel()
  await count('dialog', 0)
  for (const id of ids.slice(0, 2)) {
    if (process.platform !== 'win32') await shellLine(id, '')
    vt(id, '\x1b]2;Shell\x07')
  }
  await count('.agents', 0)
  await context('.focused .screen')
  await count('[role=menuitem]', 9)
  await pick('Copy session ID')
  await wait('document.querySelector("[role=alert]")?.innerText==="No agent"')
  await count('dialog', 0)
  await require('./windows.cjs')(win, paths, post, capture)
  if (process.env.FLOWMUX_CAPTURE)
    require('node:fs').writeFileSync(
      require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'bounds.json'),
      JSON.stringify(dimensions, null, 2),
    )
  console.log('Phase 2 menus, session routing, drag zones, OSC, filters and narrow layout passed')
  console.log('Live desktop integration passed')
}
