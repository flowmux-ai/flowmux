// SPDX-License-Identifier: GPL-3.0-or-later
// Reference scene: real terminal, chat and workspace tabs, simulated agent events.
// Keep the user's default shell and its output unchanged.
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async ({ js, post, click, count, capture, wait, context }) => {
  const send = (message) => js('window.flowmux.send(' + JSON.stringify(message) + ')')
  const active = () => js("document.querySelector('.tab.is-active').dataset.surface")
  const initial = await active()
  await send({ op: 'rename', id: initial, title: 'flowmux' })
  // The first shell prompt can arrive after the layout is visible. Track
  // renderer acknowledgements from before creating the terminal tabs.
  const { ipcMain } = require('electron')
  const output = new Map()
  const received = (_event, m) => {
    if (m.op === 'ack') output.set(m.id, performance.now())
  }
  if (process.platform !== 'win32') ipcMain.on('desktop:command', received)
  const signals = []
  const created = []
  const tabs = []
  const names = ['flowmux', 'flowmux-ui', 'tooling', 'docs']
  const colors = ['#79cc91', '#f38cbc', '#e9a073', '#79aff2']
  for (let i = 0; i < names.length; i++) {
    if (i) {
      await click('New workspace')
      await count('.workspace', i + 1)
    }
    const workspace = await js("document.querySelector('.workspace.active').dataset.workspace")
    if (i) created.push(workspace)
    await send({ op: 'name', workspace, name: names[i] })
    await send({ op: 'color', workspace, color: colors[i] })
    if (i === 0) {
      for (const title of ['Codex', '탭 포커스 복원']) {
        if (!tabs.length) await click('Add tab')
        else
          await send({
            op: 'surface',
            kind: 'chat',
            value: 'claude',
            pane: await js("document.querySelector('.focused[data-pane]').dataset.pane"),
          })
        await count('.tab', tabs.length + 2)
        const id = await active()
        tabs.push(id)
        await send({ op: 'rename', id, title })
        signals.push(id)
      }
    } else signals.push(await active())
  }
  await send({ op: 'activate', id: initial })
  await count('.tab', 3)
  const fonts = () =>
    js(`Array.from(document.querySelectorAll('.ws-target strong, .ws-title, .ws-path, .ws-agent .path'), el => {
      const {fontSize, fontWeight} = getComputedStyle(el)
      return [el.matches('strong') ? 'title' : 'detail', fontSize, fontWeight]
    })`)
  const before = await fonts()
  if (process.platform === 'win32') {
    // Each new ConPTY can publish its initial title late and retire a
    // synthetic presence. Wait for output acknowledged by the renderer.
    const pending = new Set(signals.filter((_, i) => i !== 1))
    const ready = (_event, m) => {
      if (m.op === 'titleSignal' && m.title === 'flowmux-design-ready') pending.delete(m.id)
    }
    ipcMain.on('desktop:command', ready)
    try {
      for (const id of pending)
        await send({ op: 'input', id, data: "$Host.UI.RawUI.WindowTitle='flowmux-design-ready'\r" })
      for (let i = 0; pending.size && i < 200; i++) await delay(50)
      assert.equal(pending.size, 0, 'PowerShell startup title acknowledgement')
    } finally {
      ipcMain.off('desktop:command', ready)
    }
    // Receiving titleSignal in the main process does not mean the host has
    // cleared the old presence yet. Wait for the subsequent layout round trip.
    await send({ op: 'activate', id: signals[4] })
    await count('.tab', 1)
  } else {
    // Let the debounced OSC title (150 ms) settle before installing
    // simulated agent presence. The second signal is a chat with no PTY.
    const shells = signals.filter((_, i) => i !== 1)
    const settled = () =>
      shells.every((id) => output.has(id) && performance.now() - output.get(id) >= 350)
    for (let i = 0; !settled() && i < 200; i++) await delay(50)
    ipcMain.off('desktop:command', received)
    assert.ok(settled(), 'Unix shell startup output acknowledgement')
    await send({ op: 'titleSignal', id: signals[4], title: 'flowmux-design-ready' })
    // An OSC title names the tab, as GTK's TerminalTitleChanged does.
    await send({ op: 'activate', id: signals[4] })
    await wait(
      "[...document.querySelectorAll('.tab')].some(t => t.innerText.includes('flowmux-design-ready'))",
    )
  }
  await send({ op: 'activate', id: initial })
  await count('.tab', 3)
  const statuses = ['done', 'blocked', 'working', 'idle', 'done']
  const showAgents = (providers) =>
    signals.forEach((presence, i) => post({ presence, name: providers[i], status: statuses[i] }))
  const original = ['codex', 'claude', 'codex', 'codex', 'claude']
  showAgents(original)
  await count('.agent-entry', 5)
  // A repainting console repeats its last title. That must not retire an agent.
  await send({ op: 'titleSignal', id: signals[4], title: 'flowmux-design-ready' })
  await delay(400)
  assert.equal(await js("document.querySelectorAll('.agent-entry').length"), 5)
  if (process.env.FLOWMUX_TEST_OFFICE)
    return require('./office-ui.cjs')({ js, post, click, count, capture, wait, signals })
  await wait("document.querySelector('.agent-desc').innerText === '응답 대기 · 탭 포커스 복원'")
  await send({ op: 'activate', id: tabs[1] })
  // The first line is the workspace name; the focused tab's title is below it.
  await wait("document.querySelector('.workspace.active .ws-title')?.innerText === '탭 포커스 복원'")
  assert.deepEqual(
    await js("Array.from(document.querySelectorAll('.ws-target strong'), el => el.innerText)"),
    names,
  )
  await capture('workspace-titles')
  const titled = await fonts()
  await send({ op: 'activate', id: initial })
  await count('.workspace.active .ws-title', 0)
  // Shell titles differ by platform. Give the other rows one height to compare.
  for (let i = 1; i < names.length; i++)
    await send({ op: 'rename', id: signals[i + 1], title: names[i] })
  await count('.ws-title', 0)
  await count('.workspace.active .ws-agent', 2)
  await count('.workspace.active .ws-agent .path', 4)
  for (const [type, size, weight] of [...before, ...titled, ...(await fonts())])
    assert.deepEqual([size, weight], type === 'title' ? ['14px', '600'] : ['12px', '400'])
  await count('.agent-entry .emblem', 5)
  await count('.ws-agent .agent-spinner', 1)
  await count('.agents .agent-spinner', 1)
  await click('Agents bar')
  await count('.agents-bar .agent-spinner', 1)
  await click('Agents bar')
  // Workspace::collect_agent_blocks sorts by rollup_rank before tab order.
  assert.deepEqual(
    await js(
      "Array.from(document.querySelectorAll('.workspace.active .ws-agent'),a=>a.querySelector('.path').textContent)",
    ),
    ['응답 대기', '응답 완료'],
  )
  // GTK omits the standalone 16px path of a pane already represented by
  // an agent block. Keep checking the original height with a separate shell.
  await count('.workspace.active .ws-path', 0)
  // Without its border. macOS adds room for the window buttons.
  const side = process.platform === 'darwin' ? 279 : 259
  const expected = [
    ['.workspace.active', 0, 43, side, 126],
    ['.workspace:nth-child(2)', 0, 169, side, 78],
    ['.workspace:nth-child(3)', 0, 247, side, 78],
    ['.workspace:nth-child(4)', 0, 325, side, 78],
    ['.ws-target', 38, 48, side - 48, 20],
    ['.ws-agent', 45, 68, side - 55, 48],
    ['.ws-agent .path', 63, 84, side - 73, 16],
    ['.agents', 0, 528, side, 252],
    ['.agents>.row', 0, 528, side, 33],
    ['.agent-entry', 6, 561, side - 12, 40],
    ['aside nav', 0, 780, side, 40],
    ['.tabbar', side + 1, 40, 1279 - side, 39],
    ['.controls', 1101, 48, 175, 26],
    ['.tab.is-active', side + 3, 44, 127, 34],
    ['.screen', side + 1, 79, 1279 - side, 741],
  ]
  const actual = await js(`${JSON.stringify(expected.map((row) => row[0]))}.map(selector=>{
    const rect=document.querySelector(selector).getBoundingClientRect()
    return [selector,...[rect.x,rect.y,rect.width,rect.height].map(Math.round)]
  })`)
  assert.deepEqual(actual, expected)
  await wait("getComputedStyle(document.querySelector('.blossom')).maskImage !== 'none'")
  assert.ok(await js(`(() => {
    const button = document.querySelector('.tab.is-active')
    const style = getComputedStyle(button)
    return style.borderTopWidth === '2px' && style.borderTopColor !== 'rgba(0, 0, 0, 0)'
  })()`), 'The active tab in a multi-tab pane has a stripe')
  await capture('reference')
  showAgents(['claude', 'opencode', 'codex', 'cline', 'agy'])
  post({ hosted: [{ instance: 'fixture', local: signals[2], provider: 'Gemini', state: 'working', notices: [], ready: true }] })
  await count('.ws-agent img.emblem', 5)
  await count('.ws-agent', 5)
  await count('.agent-entry', 5)
  const icons = "[...document.querySelectorAll('.ws-agent img.emblem')]"
  await wait(icons + '.every(img => img.naturalWidth > 0)')
  assert.equal(await js(`new Set(${icons}.map(img => img.src)).size`), 5)
  await capture('workspace-providers')
  post({ hosted: [] })
  showAgents(original)
  await count('.ws-agent .blossom', 3)
  const heights = await js(`(() => {
    const grip = document.querySelector('.agent-divider')
    grip.focus()
    const values = [grip.getAttribute('aria-valuenow')]
    for (const key of ['ArrowUp','ArrowDown']) {
      grip.dispatchEvent(new KeyboardEvent('keydown',{key,bubbles:true,cancelable:true}))
      values.push(grip.getAttribute('aria-valuenow'))
    }
    return values.map(Number)
  })()`)
  assert.deepEqual(heights, [252, 264, 252])
  await click('Split right')
  await count('.pane', 2)
  assert.equal(await js(`Array.from(document.querySelectorAll('.pane .tabbar'))
    .filter(bar => getComputedStyle(bar).borderTopColor !== 'rgba(0, 0, 0, 0)').length`), 1)
  await count('.workspace.active .ws-path', 1)
  assert.deepEqual(
    await js(
      "Array.from(document.querySelectorAll('.workspace'),w=>[w.offsetHeight, Math.round(w.getBoundingClientRect().y)])",
    ),
    [
      [142, 43],
      [78, 185],
      [78, 263],
      [78, 341],
    ],
  )
  // Changing a WebGL canvas size discards its pixels. Both panes must paint
  // before Chromium composites the resized frame.
  const resized = await js(`(async () => {
    for (const terminal of document.querySelectorAll('.xterm'))
      terminal.dispatchEvent(new WheelEvent('wheel', { bubbles: true }))
    const grids = [...document.querySelectorAll('.xterm-screen > canvas:not(.xterm-link-layer)')]
    if (grids.length !== 2) return null
    const width = Object.getOwnPropertyDescriptor(HTMLCanvasElement.prototype, 'width')
    const paints = grids.map(() => 0)
    let blank = 0
    for (const [i, canvas] of grids.entries()) {
      const gl = canvas.getContext('webgl2')
      const draw = gl.drawElementsInstanced
      gl.drawElementsInstanced = function(...args) {
        paints[i]++
        return draw.apply(this, args)
      }
      Object.defineProperty(canvas, 'width', {
        configurable: true,
        get: width.get,
        set(value) {
          width.set.call(this, value)
          const before = paints[i]
          queueMicrotask(() => { if (paints[i] === before) blank++ })
        }
      })
    }
    const split = document.querySelector('.split-first')
    const original = split.style.flexBasis
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
    for (const size of ['45%', '40%', '55%', original]) {
      split.style.flexBasis = size
      await frame()
      await frame()
    }
    for (const canvas of grids) {
      delete canvas.width
      delete canvas.getContext('webgl2').drawElementsInstanced
    }
    return { paints, blank }
  })()`)
  if (resized) {
    assert.ok(resized.paints.every(n => n > 0))
    assert.equal(resized.blank, 0, 'A resized terminal frame was left blank')
    console.log('Both split terminal canvases repainted within each resize frame')
  }
  const shell = await js("document.querySelector('.focused .tab.is-active').dataset.surface")
  assert(![initial, ...tabs].includes(shell))
  await send({ op: 'close', id: shell })
  await count('.pane', 1)
  await count('.workspace.active .ws-path', 0)
  // Add Chat lists detected agents in GTK order (new_chat.rs). Path rules are
  // covered by chat-directory.test.cjs.
  await click('Add chat')
  await wait("document.querySelectorAll('dialog select#provider option').length===6")
  assert.deepEqual(
    await js(
      "Array.from(document.querySelectorAll('dialog select#provider option'), o=>o.textContent)",
    ),
    ['Codex', 'Claude', 'OpenCode', 'Gemini', 'Cline', 'Antigravity'],
  )
  // The agent reports its models; a model with its own levels needs a choice (new_chat.rs).
  await wait("document.querySelectorAll('dialog #chat-model option').length===2")
  assert.equal(await js("document.querySelector('dialog button.ok').textContent"), 'Start Chat')
  assert.deepEqual(
    await js("Array.from(document.querySelectorAll('dialog label[for]'), l=>l.textContent)"),
    ['Model', 'Reasoning effort', 'Access'],
  )
  assert.deepEqual(
    await js("Array.from(document.querySelectorAll('dialog #chat-model option'), o=>o.textContent)"),
    ['GPT Test', 'GPT Mini'],
  )
  const choose = (selector, value) =>
    js(`{const s=document.querySelector(${JSON.stringify(selector)})
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype,'value').set.call(s,${JSON.stringify(value)})
    s.dispatchEvent(new Event('change',{bubbles:true}))}`)
  assert.equal(await js("document.querySelector('dialog button.ok').disabled"), true)
  await choose('#chat-effort', 'high')
  await wait("document.querySelector('dialog button.ok').disabled===false")
  // A model without its own levels has no effort choice.
  await choose('#chat-model', 'gpt-mini')
  await count('dialog #chat-effort', 0)
  await choose('#chat-access', 'full-access')
  await wait("document.querySelector('dialog button.ok').disabled===true")
  await capture('chat-full-access')
  assert.ok(await js(`(() => {
    const label = document.querySelector('.chat-confirm')
    const box = label.control.getBoundingClientRect()
    const text = document.createRange()
    text.selectNodeContents(label.lastChild)
    const line = text.getClientRects()[0]
    return box.left === document.querySelector('#chat-access').getBoundingClientRect().left &&
      line.left > box.right && line.left - box.right <= 12 &&
      Math.abs(box.top + box.height / 2 - line.top - line.height / 2) <= 2
  })()`), 'Full Access checkbox should sit beside the first line of its label')
  await js("document.querySelector('.chat-confirm').click()")
  await wait("document.querySelector('dialog button.ok').disabled===false")
  await js("document.querySelector('dialog button.ok').click()")
  await count('dialog', 0)
  // The composer's settings follow GTK's popover: the agent's own choices,
  // Plan, then the conversation actions.
  const summary = "document.querySelector('.chat-settings')?.innerText"
  await wait(summary + ".includes('GPT Mini · Full Access')")
  const chatTab = await active()
  const item = (label) =>
    js(
      "Array.from(document.querySelectorAll('dialog.menu [role^=menuitem]')).find(b=>b.textContent.trim()===" +
        JSON.stringify(label) +
        ').click()',
    )
  await click('Chat settings')
  await count('dialog.menu', 1)
  assert.deepEqual(
    await js("Array.from(document.querySelectorAll('dialog.menu .menu-group'), el=>el.innerText)"),
    ['Model', 'Access'],
  )
  assert.deepEqual(
    await js("Array.from(document.querySelectorAll('dialog.menu [aria-checked=true]'), el=>el.textContent)"),
    ['GPT Mini', 'Full Access'],
  )
  await item('Workspace')
  await wait(summary + ".includes('GPT Mini · Workspace')")
  await click('Chat settings')
  await item('Full Access')
  await wait(summary + ".includes('GPT Mini · Full Access')")
  // A changed access is confirmed again when a message is sent; Cancel keeps the draft.
  await js(`{
    const field=document.querySelector('.compose textarea')
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,'Check access')
    field.dispatchEvent(new Event('input',{bubbles:true}))
  }`)
  await js("document.querySelector('.compose button[aria-label=Send]').click()")
  await wait("document.querySelector('dialog h2')?.textContent==='Allow full access?'")
  assert.equal(
    await js("document.querySelector('dialog button.danger').textContent"),
    'Allow for this chat',
  )
  const { webContents } = require('electron').BrowserWindow.getAllWindows()[0]
  for (const [keyCode, label] of [
    ['Right', 'Allow for this chat'],
    ['Right', 'Allow for this chat'],
    ['Left', 'Cancel'],
    ['Left', 'Cancel'],
  ]) {
    for (const type of ['keyDown', 'keyUp']) webContents.sendInputEvent({ type, keyCode })
    await delay(50)
    assert.equal(await js('document.activeElement.innerText'), label)
  }
  await js('document.querySelector("dialog").dispatchEvent(new Event("cancel",{cancelable:true}))')
  await count('dialog', 0)
  assert.equal(await js("document.querySelector('.compose textarea').value"), 'Check access')
  assert.equal(await js("document.querySelectorAll('.chat-message').length"), 0)
  // New conversation asks first, as GTK does; Cancel keeps the chat.
  await click('Chat settings')
  await item('New conversation')
  await wait("document.querySelector('dialog h2')?.textContent==='Start a new conversation?'")
  assert.equal(await js("document.querySelector('dialog button.danger').textContent"), 'Clear')
  assert.equal(await js('document.activeElement.innerText'), 'Cancel')
  await js('document.querySelector("dialog").dispatchEvent(new Event("cancel",{cancelable:true}))')
  await count('dialog', 0)
  assert.equal(await js("document.querySelector('.compose textarea').value"), 'Check access')
  // A new conversation in the same tab must check file links again.
  const files = ['old note.md', 'new note.md'].map(name =>
    require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, name).replaceAll('\\', '/'),
  )
  const reply = (text) => post({ chat: chatTab, automatic: 'Files', text })
  require('node:fs').writeFileSync(files[0], '')
  reply('`' + files[0] + '`')
  await count('.reply .chat-link[data-path]', 1)
  require('node:fs').renameSync(files[0], files[1])
  await click('Chat settings')
  await item('New conversation')
  await wait("document.querySelector('dialog h2')?.textContent==='Start a new conversation?'")
  await js("document.querySelector('dialog button.danger').click()")
  // The draft goes on in the new conversation.
  await count('.reply', 0)
  assert.equal(await js("document.querySelector('.compose textarea').value"), 'Check access')
  await wait(summary + ".includes('GPT Mini · Full Access')")
  reply('`' + files.join('` and `') + '`')
  const links = "Array.from(document.querySelectorAll('.reply .chat-link[data-path]'), el=>el.dataset.path)"
  await wait(links + '.includes(' + JSON.stringify(files[1]) + ')')
  assert.deepEqual(await js(links), [files[1]])
  await send({ op: 'close', id: chatTab })
  await wait('document.querySelector(\'.tab[data-surface="' + chatTab + '"]\')===null')
  // GTK gives only terminal tabs folder and session items (workspace_view.rs).
  const tabItems = async (id) => {
    await context('.tab[data-surface="' + id + '"]')
    await count('dialog.menu', 1)
    const labels = await js(
      "Array.from(document.querySelectorAll('dialog.menu [role=menuitem]'), el=>el.textContent.trim())",
    )
    await js(
      'document.querySelector("dialog").dispatchEvent(new Event("cancel",{cancelable:true}))',
    )
    await count('dialog', 0)
    return labels
  }
  assert.deepEqual(await tabItems(tabs[1]), ['Copy URL', 'Move›'])
  assert.deepEqual(await tabItems(tabs[0]), [
    'Show in folder',
    'Copy path',
    'Copy session ID',
    'Move›',
  ])
  // Workspace overview, as in GTK workspace_overview.rs.
  const key = (init) =>
    js(
      'document.activeElement.dispatchEvent(new KeyboardEvent("keydown",' +
        JSON.stringify({ bubbles: true, ...init }) +
        '))',
    )
  const toggle = () => key({ key: 'k', ctrlKey: true, altKey: true })
  // Every visible control has an accessible name for screen readers.
  assert.deepEqual(
    await js(`(()=>{
    const name=(el)=>(el.getAttribute('aria-label')||(el.labels&&el.labels[0]?.textContent)||el.textContent||el.title||el.placeholder||el.alt||'').trim()
    return Array.from(document.querySelectorAll('button,a[href],input,select,textarea,[role],[tabindex]:not([tabindex="-1"])'))
      .filter(el=>el.matches('button,a,input,select,textarea,[tabindex],[role=button],[role=tab],[role=menuitem]'))
      .filter(el=>el.getClientRects().length && !el.closest('.xterm,[aria-hidden=true]') && !name(el))
      .map(el=>el.outerHTML.slice(0,160))})()`),
    [],
  )
  await click('Workspace overview')
  await wait("document.querySelector('.overview h2')?.innerText==='4 Workspaces'")
  await wait("document.activeElement?.closest('.card')?.classList.contains('active')")
  assert.equal(await js("document.querySelectorAll('.overview .card').length"), 4)
  assert.equal(await js("document.querySelectorAll('.overview .card .mini-pane').length>=4"), true)
  assert.equal(await js('document.title'), 'Workspace overview mode')
  await wait(`Array.from(document.querySelectorAll('.mini-pane canvas')).some(canvas => {
    if (canvas.clientWidth < 80 || canvas.clientHeight < 40) return false
    const pixels = canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height).data
    return pixels.some((v, i) => i % 4 === 0 && v !== pixels[0])
  })`)
  await key({ key: 'ArrowRight' })
  await wait(
    "document.activeElement===document.querySelectorAll('.overview .card > button:first-child')[1]",
  )
  await capture('overview')
  await toggle()
  await count('.overview', 0)
  assert.notEqual(await js('document.title'), 'Workspace overview mode')
  await toggle()
  await count('.overview', 1)
  await key({ key: 'Escape' })
  await count('.overview', 0)
  await send({ op: 'rename', id: initial, title: '' })
  for (const workspace of created) await send({ op: 'closeWorkspace', workspace })
  for (const id of tabs) await send({ op: 'close', id })
  await count('.workspace', 1)
  await count('.tab', 1)
  await count('.agents', 0)
}
