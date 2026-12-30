// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs'),
  path = require('node:path'),
  assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async ({
  win,
  js,
  post,
  click,
  count,
  capture,
  wait,
  paths,
  connection,
  state,
}) => {
  const windows = process.platform === 'win32'
  const cli = process.env.FLOWMUX_TEST_CLI || (windows && path.resolve('bin/cli/flowmux.exe'))
  const cliClose =
    cli &&
    (async () => {
      const { surface, pane } = await js(
        "({surface:document.querySelector('.tab.is-active').dataset.surface,pane:document.querySelector('.tab.is-active').closest('[data-pane]').dataset.pane})",
      )
      const endpoint = windows
        ? connection.control.replace('pipe\\flowmux-', 'pipe\\flowmux-origin-')
        : path.join(path.dirname(connection.control), 'origin')
      const env = { ...process.env, FLOWMUX_SOCKET_PATH: endpoint }
      if (windows) env.FLOWMUX_CLI_TOKEN = connection.token
      return require('node:util').promisify(require('node:child_process').execFile)(
        cli,
        ['close-tab', surface, '--pane', pane],
        { env, windowsHide: true, timeout: 18000 },
      )
    })
  const root = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'sample')
  fs.mkdirSync(root, { recursive: true })
  if (!process.env.FLOWMUX_TEST_REOPEN)
    fs.writeFileSync(
      path.join(root, 'hello.md'),
      '# Flowmux\n\nShared desktop\n\n```mermaid\nflowchart LR\n  Shell --> Editor\n  Editor --> Review\n```\n\n<kbd>Ctrl</kbd> + <kbd>S</kbd>',
    )
  const command = (q) => js('window.flowmux.send(' + JSON.stringify(q) + ')')
  const id = () => js("document.querySelector('.tab.is-active').dataset.surface")
  const closeChat = () =>
    js(`document.querySelector('.tab.is-active [aria-label="Close tab"]').click()`)
  const initial = await id()
  async function sample(stage, tabs = 2) {
    if (!process.env.FLOWMUX_MIXED_BENCH) return
    await require('./measure.cjs')(stage, tabs, 1400, state)
  }
  await sample('startup', 1)
  const cancel = () => js("document.querySelector('dialog').dispatchEvent(new Event('cancel'))")
  const button = (label) =>
    js(
      "Array.from(document.querySelectorAll('button')).find(b=>b.innerText.trim()===" +
        JSON.stringify(label) +
        ').click()',
    )
  if (process.env.FLOWMUX_TEST_REOPEN) {
    await count('.workspace', 2)
    assert.equal(paths.size, 5)
    await js("document.querySelectorAll('.ws-target')[1].click()")
    await count('.tab', 4)
    await wait(
      `document.querySelector('[aria-label="Add chat"]')?.title==='Add chat (Ctrl+Shift+J)'`,
    )
    await js("document.querySelectorAll('[role=tab]')[1].click()")
    await wait(
      "document.querySelector('iframe')?.contentDocument?.querySelector('.view-lines')?.textContent.includes('Saved')",
    )
    await require('./editor-ui.cjs')({ win, root, js, wait, capture, cliClose, reopen: true })
    await js("document.querySelectorAll('[role=tab]')[1].click()")
    await click('Agent sessions')
    await wait(
      "document.querySelector('.reply')?.innerText.includes('Flowmux desktop integration test')",
    )
    await wait("!!document.querySelector('[data-session-id=test-session]')")
    await wait("document.querySelector('.question img.chat-thumbnail')?.naturalWidth===72")
    await js("document.querySelector('.question .open-image').click()")
    await wait("document.querySelector('.chat-preview img')?.naturalWidth===100")
    await js("document.querySelector('.chat-preview').close()")
    await count('.chat-preview', 0)
    // A persisted provider session ID does not mean the provider is connected.
    await closeChat()
    await wait("document.querySelector('dialog h2')?.innerText==='Close chat tab?'")
    await count('dialog .keep', 0)
    assert.equal(await js("document.querySelector('dialog .danger').innerText"), 'Close')
    await cancel()
    await count('dialog', 0)
    console.log('Restored a saved image thumbnail after a full restart')
    assert.equal(
      await js(
        "document.querySelector('.transcript').innerText.split('경로도 함께 표시해 주세요').length",
      ),
      2,
    )
    await wait("document.querySelector('.chat-context')?.innerText==='20%'")
    assert.match(await js("document.querySelector('.chat-context').title"), /41k in · 43 out/)
    console.log(
      'Restored both workspaces, Monaco document, chat session ID and browser tab without reissuing commands',
    )
    return
  }
  if (!process.env.FLOWMUX_MIXED_BENCH) {
    await delay(700)
    await command({ op: 'input', id: initial, data: 'git --no-pager branch --list\r' })
    await delay(550)
    await command({
      op: 'input',
      id: initial,
      data: windows
        ? "Write-Host ' Flowmux ' -BackgroundColor Cyan -ForegroundColor Black; Write-Host ' PowerShell ' -BackgroundColor Green -ForegroundColor Black\r"
        : "printf '\\033[30;106m Flowmux \\033[0m\\n\\033[30;102m Shell       \\033[0m\\n'\r",
    })
    // Check painted terminal pixels. A PTY may deliver SGR bytes even when
    // the active renderer loses color. Count solid backgrounds independently
    // so syntax highlighting or the prompt alone cannot pass the test.
    const area = await js(`(() => {
      const r = document.querySelector('.xterm-screen').getBoundingClientRect()
      return {x:Math.round(r.x),y:Math.round(r.y),width:90,height:Math.round(r.height)}
    })()`)
    let cyan = 0,
      green = 0
    // The same point size is drawn at 3/4 of the pixels on macOS, in both directions.
    const enough = process.platform === 'darwin' ? 700 * 0.75 ** 2 : 700
    for (let i = 0; i < 24; i++) {
      await delay(150)
      const shot = await win.webContents.capturePage(area, { stayHidden: true, stayAwake: true })
      const pixels = shot.toBitmap()
      cyan = green = 0
      for (let p = 0; p < pixels.length; p += 4) {
        const b = pixels[p],
          g = pixels[p + 1],
          r = pixels[p + 2]
        if (g > 145 && g - r > 55 && b - r > 60 && Math.abs(g - b) < 40) cyan++
        // GTK's default bright green (#b9ca4a) is close to yellow.
        else if (g > 155 && g >= r && g - b > 46) green++
      }
      if (cyan > enough && green > enough) break
    }
    await capture('colors')
    assert(cyan > enough && green > enough, `Rendered terminal colors: cyan=${cyan} green=${green}`)
    console.log('Rendered terminal colors passed', { cyan, green })
  }
  await click('Options')
  await count('.opt-fields', 1)
  await capture('options')
  const option = (name, value) =>
    js(`{
    const target=document.querySelector('dialog input[name="${name}"]')
    target.focus()
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(target,${JSON.stringify(value)})
    target.dispatchEvent(new Event('input',{bubbles:true}))
    // A hidden Electron test window can change activeElement without emitting blur.
    target.dispatchEvent(new FocusEvent('focusout',{bubbles:true}))
  }`)
  const preferences = () =>
    JSON.parse(
      fs.readFileSync(path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'options.json'), 'utf8'),
    )
  await count('.options .actions', 0)
  const auto = "document.querySelector('input[name=chat_auto_allow]')"
  const claudeCheck = "document.querySelector('input[name=chat_auto_allow_agents][value=Claude]')"
  const selectClaude = async () => {
    await wait(auto + '?.checked===false')
    await count('.auto-warning', 1)
    await count('.auto-agents', 0)
    await js(auto + '.click()')
    // Every chat agent, as in GTK.
    await count('.auto-agents input', 6)
    await count('.auto-agents input[value="Cline"]', 1)
    await js(claudeCheck + '.click()')
    await wait(claudeCheck + '?.checked')
    assert.deepEqual(preferences().chat_auto_allow_agents, ['Claude'])
    assert.equal(preferences().chat_auto_allow, true)
  }
  await selectClaude()
  // Two clicks can precede either IPC response. Keep the unrelated selection.
  await js(`for(const agent of ['Codex','Gemini'])
    document.querySelector('.auto-agents input[value="'+agent+'"]').click()`)
  await wait("document.querySelectorAll('.auto-agents input:checked').length===3")
  assert.deepEqual(preferences().chat_auto_allow_agents, ['Claude', 'Codex', 'Gemini'])
  await js("document.querySelectorAll('.auto-agents input:checked:not([value=Claude])').forEach(e=>e.click())")
  await wait("document.querySelectorAll('.auto-agents input:checked').length===1")
  await js(claudeCheck + '.scrollIntoView({block:"center"})')
  await capture('experimental-chat')
  await js(auto + '.click()')
  await count('.auto-agents', 0)
  assert.equal(preferences().chat_auto_allow, false)
  assert.deepEqual(preferences().chat_auto_allow_agents, ['Claude'])
  await js("document.querySelector('.opt-fields').scrollTop=0")
  await button('About')
  await wait("document.querySelector('.option-modal')?.innerText.includes('Flowmux v0.')")
  await button('OK')
  await count('dialog', 1)
  const pick = (name, value) =>
    js(`{
    const select=document.querySelector('dialog select[name="${name}"]')
    select.value=${JSON.stringify(String(value))}
    if(select.selectedIndex===-1)throw Error('Missing option in '+select.name)
    select.dispatchEvent(new Event('change',{bubbles:true}))
  }`)
  const resume = "document.querySelector('input[name=auto_resume_agent_sessions]')"
  await wait(resume + '.checked')
  await count('input[name=agent_idle_timeout_minutes]:disabled', 1)
  assert.equal(
    await js("document.querySelector('input[name=agent_idle_timeout_minutes]').value"),
    '30',
  )
  await js(resume + ".scrollIntoView({block:'center'});" + resume + '.click()')
  await wait('!' + resume + '.checked')
  assert.equal(preferences().auto_resume_agent_sessions, false)
  await capture('session-restoration')
  const cycle = "document.querySelector('.terminal').style.getPropertyValue('--cursor-cycle')"
  // Keep the memory benchmark's sequence of option changes stable.
  if (!process.env.FLOWMUX_MIXED_BENCH) {
    const interval = "document.querySelector('input[name=cursor_blink_interval_ms]')"
    assert.equal(await js(cycle), '1060ms')
    assert.equal(await js(interval + '.value'), '530')
    for (const invalid of [90, 2010]) {
      await option('cursor_blink_interval_ms', invalid)
      assert.equal(await js(interval + '.value'), '530')
      assert.equal(preferences().cursor_blink_interval_ms, undefined)
    }
    await option('cursor_blink_interval_ms', 370)
    await wait(cycle + "==='740ms'")
    assert.equal(preferences().cursor_blink_interval_ms, 370)
    const blink = "document.querySelector('input[name=cursor_blink]')"
    await js(blink + '.click()')
    await wait('!' + blink + '.checked')
    assert.equal(preferences().cursor_blink, false)
    await js(blink + '.click()')
    await wait(blink + '.checked')
    await js(interval + ".scrollIntoView({block:'end'})")
    await capture('cursor-interval')
  }
  await count('button[name=font_family]', 1)
  await option('font_size', 97)
  assert.equal(await js("document.querySelector('input[name=font_size]').value"), '11')
  await option('font_size', 12)
  await wait('!!document.querySelector(\'select[name=zoom_percent] option[value="108"]\')')
  await pick('zoom_percent', 108)
  await wait("document.querySelector('select[name=zoom_percent]').value==='108'")
  await option('font_size', 14)
  await wait("document.querySelector('input[name=font_size]').value==='14'")
  assert.equal(await js("document.querySelector('select[name=zoom_percent]').value"), '108')
  await pick('chat_line_height_percent', 160)
  await wait("document.querySelector('select[name=chat_line_height_percent]').value==='160'")
  await pick('chat_line_height_percent', '')
  await wait("document.querySelector('select[name=chat_line_height_percent]').value===''")
  assert.equal(preferences().chat_line_height_percent, null)
  const automatic = "document.querySelector('input[name=focus_border_auto]')"
  await js(automatic + '.click()')
  await wait("!document.querySelector('.opacity-picker input').disabled")
  await js(`{
    const slider=document.querySelector('.opacity-picker input')
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(slider,64)
    slider.dispatchEvent(new Event('input',{bubbles:true}))
  }`)
  await wait("document.querySelector('input[name=focus_border_opacity]').value==='64'")
  assert.equal(preferences().focus_border_opacity, undefined)
  await js(
    "document.querySelector('.opacity-picker input').dispatchEvent(new Event('change',{bubbles:true}))",
  )
  await wait("document.documentElement.style.getPropertyValue('--pane-focus')==='#fff4b3a3'")
  assert.equal(preferences().focus_border_opacity, 64)
  await js(automatic + '.click()')
  await wait("document.querySelector('.opacity-picker input').disabled")
  if (windows) {
    assert.equal(await js("document.querySelector('select[name=shell_preset]').value"), 'powershell')
    await pick('shell_preset', 'custom')
    await count('input[name=default_shell]', 1)
  }
  await option('default_shell', 'unknown.exe')
  await wait("document.querySelector('[role=alert]')?.innerText.includes('absolute path')")
  assert.equal(preferences().default_shell, undefined)
  if (windows) await pick('shell_preset', 'cmd')
  else await option('default_shell', '/bin/sh')
  await option('terminal_wheel_scroll_multiplier', 1.25)
  await button('Theme')
  await count('.color-preview span', 16)
  const userTheme = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'theme')
  fs.writeFileSync(userTheme, 'background = #123456\npalette = 1=#fd1020\nfont-size = 17\n')
  await js("window.flowmux.service({op:'options',options:{theme:null}})")
  await wait(
    "getComputedStyle(document.querySelector('.color-preview')).backgroundColor==='rgb(18, 52, 86)'",
  )
  assert.equal(preferences().user_theme, undefined)
  fs.unlinkSync(userTheme)
  await option('background', '#fbfbfa')
  await js(
    "const theme=document.querySelector('dialog select');theme.value='light';theme.dispatchEvent(new Event('change',{bubbles:true}))",
  )
  await wait("document.documentElement.classList.contains('light')")
  assert.equal(preferences().terminal_wheel_scroll_multiplier, 1.25)
  assert.equal(
    preferences().default_shell,
    windows ? path.join(process.env.SystemRoot, 'System32', 'cmd.exe') : '/bin/sh',
  )
  await count('dialog', 1)
  await button('Close')
  if (!process.env.FLOWMUX_MIXED_BENCH) {
    // Four ticks at 1.25× must reach the application as five mouse reports.
    const { ipcMain } = require('electron')
    const commands = ipcMain.listeners('desktop:command')
    const reports = []
    const record = (_, m) => {
      if (m.op === 'input' && m.id === initial) {
        reports.push(m)
        post({ written: initial })
      }
    }
    const mode = async (sequence) => {
      await js('delete document.documentElement.dataset.rows')
      post({ id: initial, bytes: Buffer.from(sequence), fixture: 'last' })
      await wait('document.documentElement.dataset.rows !== undefined')
    }
    // Keep test mouse reports out of the shell's command line.
    await mode('\x1b[?1000h')
    for (const listener of commands) ipcMain.off('desktop:command', listener)
    ipcMain.on('desktop:command', record)
    try {
      for (const binary of [true, false]) {
        if (!binary) await mode('\x1b[?1006h')
        reports.length = 0
        await js(`{
          const el=document.querySelector('.xterm-screen')
          const {x,y}=el.getBoundingClientRect()
          for(let i=0;i<4;i++) el.dispatchEvent(new WheelEvent('wheel',{
            bubbles:true,cancelable:true,deltaMode:1,deltaY:-1,clientX:x+40,clientY:y+40
          }))
        }`)
        await js("window.flowmux.service({op:'version'})")
        const data = reports.filter(m => m.binary === binary).map(m => m.data).join('')
        assert.equal(data.match(binary ? /\x1b\[M/g : /\x1b\[<64;/g)?.length, 5)
      }
    } finally {
      ipcMain.off('desktop:command', record)
      for (const listener of commands) ipcMain.on('desktop:command', listener)
      await mode('\x1b[?1006l\x1b[?1000l')
    }
    // Trigger the real renderer's focus handler even in a hidden test window.
    const renderer = await js(`(async()=>{
    const el=document.querySelector('.xterm-helper-textarea')
    // xterm's DOM renderer checks document.hasFocus() in addition to
    // textarea focus. The integration window stays hidden throughout.
    document.hasFocus=()=>true
    const original=window.setInterval
    const delays=[]
    window.setInterval=(fn,ms,...args)=>{
      delays.push(ms)
      return original(fn,ms,...args)
    }
    try {
      el.focus()
      el.dispatchEvent(new FocusEvent('blur'))
      await Promise.resolve()
      el.dispatchEvent(new FocusEvent('focus'))
      for(let n=0;n<60;n++){
        const cursor=document.querySelector('.xterm-cursor-blink')
        if(cursor&&getComputedStyle(cursor).animationDuration==='0.74s')return 'DOM'
        if(delays.includes(370))return 'WebGL'
        await new Promise(done=>setTimeout(done,40))
      }
      return 'Unexpected cursor timing '+JSON.stringify([delays,document.querySelector('.xterm-cursor')?.className])
    } finally {
      delete document.hasFocus
      window.setInterval=original
    }
  })()`)
    assert.match(renderer, /^(WebGL|DOM)$/)
    console.log(renderer + ' cursor timer verified at 370 ms')
  }
  assert(Math.abs(win.webContents.getZoomFactor() - 1.08) < 0.001)
  await wait("document.documentElement.style.getPropertyValue('--pane-focus')==='#175cd3ff'")
  await wait("document.documentElement.style.getPropertyValue('--term-bg')==='#fbfbfa'")
  if (windows && !process.env.FLOWMUX_MIXED_BENCH) {
    const original = state().pids[initial]
    await click('Add tab')
    await count('.tab', 2)
    const cmd = await id()
    const folder = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'cmd folder')
    fs.mkdirSync(folder)
    await delay(500)
    await command({ op: 'input', id: cmd, data: 'if /i "%COMSPEC:~-7%"=="cmd.exe" cd /d "' + folder + '"\r' })
    for (let i = 0; i < 120 && paths.get(cmd) !== folder; i++) await delay(60)
    assert.equal(paths.get(cmd), folder)
    await command({ op: 'input', id: cmd, data: 'exit\r' })
    await count('.tab', 1)
    assert.equal(state().pids[initial], original)
    console.log('New cmd tab reported its directory and preserved the running PowerShell')
  }
  await click('Options')
  await wait("document.querySelector('.opacity-picker input').value==='100'")
  await capture('options-light')
  if (windows) {
    assert.equal(await js("document.querySelector('select[name=shell_preset]').value"), 'cmd')
    await pick('shell_preset', 'powershell')
    await wait("document.querySelector('select[name=shell_preset]').value==='powershell'")
    assert.ok(!preferences().default_shell)
  } else await option('default_shell', '')
  await pick('zoom_percent', 100)
  await button('Skills')
  await count('.skill', 2)
  await count('.skill-agent', 10)
  await js("document.querySelectorAll('.skill summary').forEach(el => el.click())")
  await count('.skill details[open] pre', 2)
  assert.ok(await js("[...document.querySelectorAll('.skill pre')].every(el => el.innerText.trim())"))
  await js("document.querySelectorAll('.skill summary').forEach(el => el.click())")
  const skillPath = path.join(
    process.env.FLOWMUX_DESKTOP_PROFILE,
    '.agents',
    'skills',
    'flowmux-browser',
    'SKILL.md',
  )
  const rows = await js(`Array.from(document.querySelectorAll('.skill-agent'),
    row=>[row.closest('.skill').dataset.skill,row.dataset.agent])`)
  for (const [skill, agent] of rows) {
    const sample = skill === 'flowmux-browser' && agent === 'Codex'
    if (process.env.FLOWMUX_MIXED_BENCH && !sample) continue
    const row = `document.querySelector('.skill[data-skill="${skill}"] [data-agent="${agent}"]')`
    for (const [action, status] of [['Install', 'Up to date'], ['Remove', 'Install']]) {
      const control = `Array.from(${row}.querySelectorAll('button')).find(b=>b.innerText==='${action}')`
      await wait(control + '?.disabled===false')
      await js(control + '.click()')
      await wait(`${row}.querySelector('button').innerText==='${status}'`)
      if (sample) {
        assert.equal(fs.existsSync(skillPath), action === 'Install')
        if (action === 'Install') {
          await capture('skills')
          const original = fs.readFileSync(skillPath, 'utf8')
          fs.writeFileSync(skillPath, 'Edited fixture')
          await button('Refresh status')
          const update = row + ".querySelector('button')"
          await wait(update + ".innerText==='Update' && !" + update + '.disabled')
          await js(update + '.click()')
          await wait(update + ".innerText==='Up to date'")
          assert.equal(fs.readFileSync(skillPath, 'utf8'), original)
          const dir = path.dirname(skillPath)
          const backup = fs.readdirSync(dir).find(name => name.startsWith('SKILL.md.flowmux-backup-'))
          assert.ok(backup)
          assert.equal(fs.readFileSync(path.join(dir, backup), 'utf8'), 'Edited fixture')
          console.log('Skill update restored the bundled file and backed up the edit')
        }
      }
    }
  }
  await button('Run diagnostics')
  await wait("document.querySelector('.doctor-report p') != null")
  if (!windows) await wait("Array.from(document.querySelectorAll('.doctor-report summary')).some(s => s.innerText === 'Browser')")
  await button('Check Team setup')
  await count('.team-check', 4)
  await wait(
    "Array.from(document.querySelectorAll('.team-check')).every(e=>e.innerText.includes('Sign-in not checked') && e.innerText.includes('Lifecycle hooks need setup'))",
  )
  const agy = `document.querySelector('[data-skill=flowmux-team] [data-agent="Antigravity CLI (agy)"]')`
  const setup = await js(agy + ".querySelector('.team-check').innerText")
  assert.equal(setup.includes('flowmux hooks setup --agent antigravity'), !windows)
  assert.ok(await js(agy + ".innerText.includes('Set up hooks')"))
  await js("document.querySelector('[data-skill=flowmux-team]').scrollIntoView({block:'start'})")
  await capture('team-check')
  await js(
    "Array.from(document.querySelectorAll('[data-skill=flowmux-team] [data-agent=Codex] button')).find(b=>b.innerText==='Set up hooks').click()",
  )
  await wait(
    "document.querySelector('[data-skill=flowmux-team] [data-agent=Codex] .team-check')?.innerText.includes('lifecycle entries found')",
  )
  assert.ok(fs.existsSync(path.join(process.env.FLOWMUX_DESKTOP_PROFILE, '.codex', 'hooks.json')))
  assert.ok(!fs.existsSync(skillPath))
  await button('Update')
  await wait("document.querySelector('.update-rows')?.innerText.includes('Running version')")
  await button('Theme')
  await button('Reset theme colors')
  await js(
    "const nextTheme=document.querySelector('dialog select');nextTheme.value='dark';nextTheme.dispatchEvent(new Event('change',{bubbles:true}))",
  )
  await button('Keybindings')
  await count('[data-action=copy],[data-action=paste]', 0)
  await capture('keys')
  await count('[data-action]', 40)
  const chatEdit = "document.querySelector('[data-action=new-chat-surface] button')"
  const edit = async () => {
    await js(chatEdit + '.focus();' + chatEdit + '.click()')
    await count('.option-modal input', 1)
  }
  const input = "document.querySelector('.option-modal input')"
  const enter = (value) =>
    js(`{
    const target=${input}
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(target,${JSON.stringify(value)})
    target.dispatchEvent(new Event('input',{bubbles:true}))
  }`)
  await edit()
  await enter('<Ctrl>j, <Invalid>j')
  await button('OK')
  await wait(
    "document.querySelector('.option-modal [role=alert]')?.innerText.includes('Invalid accelerator')",
  )
  await capture('key-edit')
  await button('Cancel')
  await count('dialog', 1)
  await wait('document.activeElement===' + chatEdit)
  assert.equal(preferences().keybindings?.['new-chat-surface'], undefined)
  // A key owned by another action is rejected and names that action, as in GTK.
  const taken = await js("document.querySelector('[data-action=split-right] span').innerText")
  await edit()
  await enter(taken)
  await button('OK')
  await wait(
    "document.querySelector('.option-modal [role=alert]')?.innerText.includes('is already used by Split pane right')",
  )
  await button('Cancel')
  await count('dialog', 1)
  assert.equal(preferences().keybindings?.['new-chat-surface'], undefined)
  await edit()
  await button('Unbind')
  await button('OK')
  await wait(
    "document.querySelector('[data-action=new-chat-surface] span').innerText==='(unbound)'",
  )
  assert.deepEqual(preferences().keybindings['new-chat-surface'], [])
  await edit()
  await button('Reset')
  await button('OK')
  await count('dialog', 1)
  assert.equal(preferences().keybindings['new-chat-surface'], undefined)
  await edit()
  await enter('<Ctrl>comma, F7')
  await button('OK')
  await count('dialog', 1)
  assert.deepEqual(preferences().keybindings['new-chat-surface'], ['<Ctrl>comma', 'F7'])
  await button('Reset all keybindings to defaults')
  await wait(
    "!document.querySelector('[data-action=new-chat-surface] span').innerText.includes('F7')",
  )
  assert.deepEqual(preferences().keybindings, {})
  await edit()
  const previous = await js(input + '.value')
  const press = (keys) =>
    js(
      "document.querySelector('.option-modal .option-modal').dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,cancelable:true," +
        keys +
        '}))',
    )
  await button('Capture key…')
  await count('dialog', 3)
  await wait("document.activeElement===document.querySelector('.option-modal .option-modal')")
  await press("key:'Escape'")
  await count('dialog', 2)
  assert.equal(await js(input + '.value'), previous)
  await button('Capture key…')
  await press("key:'+',code:'NumpadAdd',ctrlKey:true")
  await wait(input + ".value==='<Ctrl>KP_Add'")
  const system = process.platform === 'darwin' ? '<Super>space' : '<Alt>Tab'
  await js(
    '(()=>{const el=' +
      input +
      ';Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value").set.call(el,' +
      JSON.stringify(system) +
      ');el.dispatchEvent(new Event("input",{bubbles:true}))})()',
  )
  await wait(
    "document.querySelector('.option-modal [role=status]')?.innerText.includes('may never receive')",
  )
  await button('Capture key…')
  await press("key:'Control',ctrlKey:true")
  await count('dialog', 3)
  await capture('key-capture')
  await press("key:'j',ctrlKey:true,shiftKey:true")
  await wait(input + ".value==='<Ctrl><Shift>j'")
  await button('OK')
  await count('dialog', 1)
  assert.deepEqual(preferences().keybindings['new-chat-surface'], ['<Ctrl><Shift>j'])
  await button('General')
  await js(`const target = document.querySelector('[name=agent_notification_target]')
    target.value = 'workspace'
    target.dispatchEvent(new Event('change', { bubbles: true }))`)
  await wait("document.querySelector('[name=agent_notification_target]').value==='workspace'")
  await button('Reset to defaults')
  await count('dialog', 0)
  await wait(cycle + "==='1060ms'")
  assert.equal(preferences().cursor_blink_interval_ms, undefined)
  assert.equal(preferences().agent_notification_target, undefined)
  assert.equal(preferences().auto_resume_agent_sessions, undefined)
  assert.equal(preferences().chat_auto_allow, undefined)
  assert.equal(preferences().chat_auto_allow_agents, undefined)
  assert.equal(preferences().terminal_wheel_scroll_multiplier, undefined)
  assert.equal(preferences().theme, 'dark')
  assert.deepEqual(preferences().keybindings['new-chat-surface'], ['<Ctrl><Shift>j'])
  await wait("!document.documentElement.classList.contains('light')")
  assert.equal(win.webContents.getZoomFactor(), 1)
  await wait(`document.querySelector('[aria-label="Add chat"]')?.title==='Add chat (Ctrl+Shift+J)'`)
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'p',ctrlKey:flowmux.platform!=='darwin',metaKey:flowmux.platform==='darwin',shiftKey:true,bubbles:true}))",
  )
  await wait(
    `Array.from(document.querySelectorAll('dialog.palette button')).some(btn=>btn.innerText.includes('Add Chat')&&btn.querySelector('small')?.innerText==='Ctrl+Shift+J')`,
  )
  await capture('custom-keys')
  await cancel()
  await count('dialog', 0)
  if (!windows && !process.env.FLOWMUX_MIXED_BENCH) {
    const dir = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'review')
    assert.equal(paths.get(initial), dir)
    const targets = ['new_surface', 'split_down']
    const commands = targets.map((target) => ({
      id: target,
      label: target,
      target,
      run: ['sh', '-c', 'printf %s "$FLOWMUX_SURFACE_ID" > ' + target],
    }))
    const keys = 'a'.repeat(2047) + '🐈한글'.repeat(24000)
    const bytes = Buffer.byteLength(keys)
    commands.push(
      { id: 'mark', label: 'Mark', run: ['sh', '-c', 'printf x >> completed'] },
      {
        id: 'slow',
        label: 'Slow reader',
        run: [
          'sh',
          '-c',
          `stty raw -echo; touch ready; sleep 1; head -c ${bytes} > received; stty sane`,
        ],
      },
    )
    fs.writeFileSync(path.join(dir, 'cmux.json'), JSON.stringify({ commands }), { flag: 'wx' })
    const run = (command) => {
      const request = { op: 'runProjectCommand', id: initial, command }
      return js('window.flowmux.service(' + JSON.stringify(request) + ')')
    }
    const waitForSize = async (file, expected) => {
      const size = () => fs.statSync(file, { throwIfNoEntry: false })?.size
      for (let i = 0; i < 500 && size() !== expected; i++) await delay(10)
      assert.equal(size(), expected, path.basename(file))
    }
    const completed = path.join(dir, 'completed')
    const ready = path.join(dir, 'ready')
    const received = path.join(dir, 'received')
    // The service acknowledges queueing, before the interactive shell reads the line.
    for (let i = 1; i <= 40; i++) {
      await run('mark')
      await waitForSize(completed, i)
    }
    await run('slow')
    await waitForSize(ready, 0)
    post({ terminal: { id: initial, keys, request: 'large-paste' } })
    await waitForSize(received, bytes)
    assert.ok(fs.readFileSync(received, 'utf8') === keys)
    for (const file of [completed, ready, received]) fs.unlinkSync(file)
    console.log('Large terminal input reached a slow reader intact after 40 project commands')
    await js(
      'Promise.all(' +
        JSON.stringify(targets) +
        '.map(command=>window.flowmux.service({op:"runProjectCommand",id:' +
        JSON.stringify(initial) +
        ',command})))',
    )
    const output = targets.map((target) => path.join(dir, target))
    for (
      let i = 0;
      i < 100 && !output.every((p) => fs.statSync(p, { throwIfNoEntry: false })?.size);
      i++
    )
      await delay(50)
    const split = state().spaces[0].root
    assert.deepEqual(
      output.map((p) => fs.readFileSync(p, 'utf8')),
      [split.first.content.active, split.second.content.active],
    )
    for (const file of [...output, path.join(dir, 'cmux.json')]) fs.unlinkSync(file)
    for (const id of [split.second.content.active, split.first.content.active])
      await command({ op: 'close', id })
    await count('.tab', 1)
    console.log('Concurrent project commands reached their own new tab and split')
  }
  await click('Toggle Code Review')
  await wait("document.querySelectorAll('select[aria-label=History] option').length>1")
  await js(
    "const revisions=document.querySelector('select[aria-label=History]');revisions.selectedIndex=1;revisions.dispatchEvent(new Event('change',{bubbles:true}))",
  )
  await wait("!!document.querySelector('.review .diff .add')?.children[1].textContent")
  await capture('review')
  const comment = async (text) => {
    await wait("!!document.querySelector('.review-notes textarea')")
    await js(`{
     const comment=document.querySelector('.review-notes textarea')
     Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(comment,${JSON.stringify(text)})
     comment.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    if (text === 'review draft') {
      await click('Back to previous tab')
      await count('.review', 0)
      await click('Toggle Code Review')
      const retained = "document.querySelector('.review-notes textarea')?.value === 'review draft'"
      await wait(retained)
      await js('document.querySelector(\'.tab.is-active [aria-label="Close tab"]\').click()')
      await count('dialog', 1)
      await js(
        "Array.from(document.querySelectorAll('dialog button')).find(b=>b.innerText.trim()==='Close').click()",
      )
      await count('dialog', 0)
      await wait("document.body.innerText.includes('Save or cancel your review comment')")
      await wait(retained)
      await wait("!document.querySelector('.review-notes button').disabled")
    }
    await button('Add comment')
    await count('.review-notes textarea', 0)
  }
  // A line comment anchors to the selected rows' old and new line numbers.
  await js("document.querySelector('.review .diff .add').click()")
  await js(
    "document.querySelector('.review .diff').dispatchEvent(new KeyboardEvent('keydown',{key:'c',bubbles:true}))",
  )
  await comment('review draft')
  await button('File comment')
  await comment('whole file note')
  await wait(
    "document.querySelector('.review-head button[aria-expanded]')?.innerText==='Comments · 2'",
  )
  await count('.review .diff .review-card', 2)
  assert.equal(await js("document.querySelector('.diff > .review-card:first-child p').innerText"), 'whole file note')
  assert.equal(await js("document.querySelector('.diff .add + .review-card p').innerText"), 'review draft')
  await capture('review-inline-comments')
  await js("document.querySelector('.diff .add + .review-card button').click()")
  await wait("document.querySelector('.review-notes textarea')?.value==='review draft'")
  await button('Cancel')
  await count('.review .diff .review-card', 2)
  // A host layout refresh must leave the repository's comments intact.
  await command({ op: 'rename', id: await id(), title: 'Review target' })
  await wait("document.querySelector('.tab.is-active')?.innerText.includes('Review target')")
  assert.equal(
    await js("document.querySelector('.review-head button[aria-expanded]').innerText"),
    'Comments · 2',
  )
  await button('Comments · 2')
  const listed = await js("document.querySelector('.review-list').innerText")
  assert.match(listed, /· new lines \d+–\d+\s+review draft/)
  assert.match(listed, /· Whole file\s+whole file note/)
  const reviewFile = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'review-notes.json')
  const backup = fs.readFileSync(reviewFile)
  fs.writeFileSync(reviewFile, '{')
  await button('Reload saved comments')
  await wait("document.querySelector('.review [role=alert]')?.innerText.includes('Cannot load comments')")
  assert.equal(fs.readFileSync(reviewFile, 'utf8'), '{')
  assert.ok(await js("document.querySelector('[title=\"Comment on whole file\"]').disabled"))
  fs.writeFileSync(reviewFile, backup)
  await button('Reload saved comments')
  await wait("document.querySelector('.review-head button[aria-expanded]')?.innerText==='Comments · 2'")
  await button('Comments · 2')
  await js(`{
    const input=document.querySelector('.review .file-list input')
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,'no-such-file')
    input.dispatchEvent(new Event('input',{bubbles:true}))
  }`)
  await count('.review .file-list button', 0)
  await js("document.querySelector('.review-list [role=listitem] button').click()")
  await wait("!!document.querySelector('.review .file-list .highlight') && !!document.querySelector('.review .diff .selected')")
  await button('Comments · 2')
  // Read the copy without touching the user's clipboard.
  const { clipboard } = require('electron')
  const write = clipboard.writeText
  let feedback
  clipboard.writeText = (text) => {
    feedback = text
  }
  try {
    await button('Send · 2')
    await wait(
      "document.querySelector('.review-notes [role=status]')?.innerText==='Feedback copied'",
    )
  } finally {
    clipboard.writeText = write
  }
  assert.match(
    feedback,
    /^Code review feedback\nRepository: .+\nReview target: commit [0-9a-f]{40}/,
  )
  assert.match(
    feedback,
    /1\. .+ · new lines \d+–\d+\nFeedback:\nreview draft\nQuoted diff context:\n> \+/,
  )
  assert.match(feedback, /2\. .+ · Whole file\nFeedback:\nwhole file note\n$/)
  await js(
    "[...document.querySelectorAll('.review-list button')].find(b=>b.innerText==='Delete').click()",
  )
  await wait(
    "document.querySelector('.review-head button[aria-expanded]')?.innerText==='Comments · 1'",
  )
  await count('.review .diff .review-card', 1)
  if (process.platform !== 'win32') {
    // A terminal agent receives feedback only at an empty prompt while idle.
    const reviewed = await id()
    const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
    const received = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'feedback.txt')
    const status = "document.querySelector('.review-notes [role=status]')?.innerText"
    post({ presence: reviewed, name: 'codex', status: 'working' })
    await wait("!!document.querySelector('.agent-state[data-state=working]')")
    await wait(
      `!!document.querySelector('select[aria-label="Send to"] option[value="term:${reviewed}"]')`,
    )
    await js(
      `{const s=document.querySelector('select[aria-label="Send to"]');s.value='term:${reviewed}';s.dispatchEvent(new Event('change',{bubbles:true}))}`,
    )
    await button('Send · 1')
    await wait(
      status + "==='This agent is busy or waiting for approval. Send again when it is ready.'",
    )
    // A command in the terminal retires the synthetic agent; announce it again at the prompt.
    await command({
      op: 'input',
      id: reviewed,
      data: "printf '\\n› '; cat > " + JSON.stringify(received) + '\r',
    })
    for (let i = 0; i < 100 && !fs.existsSync(received); i++) await delay(50)
    await delay(300)
    post({ presence: reviewed, name: 'codex', status: 'idle' })
    await wait("!!document.querySelector('.agent-state[data-state=idle]')")
    await command({ op: 'input', id: reviewed, data: 'x' })
    await delay(300)
    await button('Send · 1')
    await wait(
      status + "!=='This agent is busy or waiting for approval. Send again when it is ready.'",
    )
    assert.match(await js(status), /^The agent already has input/)
    await command({ op: 'input', id: reviewed, data: '\x7f' })
    await delay(300)
    await button('Send · 1')
    await wait(status + "==='Feedback sent to agent'")
    for (let i = 0; i < 100 && !fs.readFileSync(received, 'utf8').includes('whole file note'); i++)
      await delay(50)
    assert.match(fs.readFileSync(received, 'utf8'), /^Code review feedback\n[\s\S]*whole file note/)
    // End cat at its empty line and retire the synthetic agent.
    await command({ op: 'input', id: reviewed, data: '\x04' })
    post({ presence: reviewed })
  }
  // Switching to a different diff of the same file must preserve the commit anchor.
  const originalNotes = fs.readFileSync(reviewFile, 'utf8')
  const sampleFile = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'review', 'sample.md')
  const originalText = fs.readFileSync(sampleFile)
  fs.appendFileSync(sampleFile, 'Working tree change only\n')
  await js(
    "{const revisions=document.querySelector('select[aria-label=History]');revisions.selectedIndex=0;revisions.dispatchEvent(new Event('change',{bubbles:true}))}",
  )
  await wait(
    "document.querySelector('.review-head button[aria-expanded]')?.innerText==='Comments · 0'",
  )
  await wait(
    "document.querySelector('.review .diff')?.innerText.includes('Working tree change only')",
  )
  await require('./review-ui.cjs')({
    js, wait, click, count, button, command, state, dir: path.dirname(sampleFile),
  })
  await click('Back to previous tab')
  await count('.review', 0)
  assert.equal(fs.readFileSync(reviewFile, 'utf8'), originalNotes)
  fs.writeFileSync(sampleFile, originalText)
  const reviews = JSON.parse(originalNotes)
  if (!process.env.FLOWMUX_MIXED_BENCH) {
    // Three million Korean characters exceed the reader's 8 MiB byte limit.
    const repo = JSON.stringify(Object.keys(reviews)[0])
    await assert.rejects(
      js(`window.flowmux.service({op:'saveReviewNotes',root:${repo},
        notes:Array.from({length:100},(_,id)=>({id,text:'한'.repeat(30000)}))})`),
      /Review comments are too large/,
    )
    assert.equal(fs.readFileSync(reviewFile, 'utf8'), originalNotes)
    assert.deepEqual(
      await js(`window.flowmux.service({op:'reviewNotes',root:${repo}})`),
      Object.values(reviews)[0],
    )
  }
  assert.deepEqual(
    Object.values(reviews).flatMap((list) => list.map((n) => n.text)),
    ['whole file note'],
  )
  await click('Worktrees')
  await wait(
    '!!document.querySelector(".tree-path")||!!document.querySelector(".project-panel .warning")',
  )
  await capture('worktrees')
  await count('.worktree-status', 1)
  assert.doesNotMatch(await js("document.querySelector('.worktree-status').innerText"), /## |\x1b/)
  await wait("document.querySelector('[aria-label=\"Remove worktree\"]')?.disabled")
  await button('Info')
  await wait("document.querySelector('dialog p')?.innerText.includes('Add sample text')")
  assert.match(await js("document.querySelector('dialog p').innerText"),
    /Path: .+\nHEAD: [0-9a-f]{40,64}\nCommit: Add sample text\nCommitted: .+\nChanges: Clean\nLocked: No\nPrunable: No/)
  await capture('worktree-info')
  await button('Close')
  await count('dialog', 0)
  await command({ op: 'launch', cwd: root })
  await count('.workspace', 2)
  await wait("document.querySelector('.workspace.active').innerText.includes('sample')")
  await count('.project-panel .warning', 1)
  await count('.tree-path', 0)
  await count('.worktree-status', 0)
  assert.equal(
    await js("document.querySelector('.project-panel .warning').innerText"),
    'Open a Git repository to view its worktrees.',
  )
  await click('Close Worktrees')
  const terminal = await id()
  await sample('twoShells')
  await click('File browser')
  await count('.file-row', 1)
  await js("document.querySelector('.file-row').click()")
  await count('iframe.editor', 1)
  await wait(
    "document.querySelector('iframe').contentDocument?.querySelector('.view-lines')?.textContent.includes('Flowmux')",
  )
  await capture('editor')
  await sample('editor')
  const editorId = await id()
  if (!process.env.FLOWMUX_MIXED_BENCH) {
    // Hit-test the visible frame. Dispatching directly on the pane bypasses iframe interception.
    const splitEditor = async (frame, direction) => {
      const pane = await js("document.querySelector('.focused').dataset.pane")
      const { left, top, width, height } = await js(
        `document.querySelector('${frame}').getBoundingClientRect().toJSON()`,
      )
      const x = Math.round(left + width * 0.75)
      const y = Math.round(top + height * (direction === 'horizontal' ? 0.8 : 0.2))
      const target = `document.elementFromPoint(${x}, ${y})`
      assert.ok(await js(`${target}.matches('${frame}')`))
      await js(`{
        window.dragTransfer = new DataTransfer()
        document.querySelector('.tab.is-active').dispatchEvent(
          new DragEvent('dragstart', {bubbles:true, dataTransfer:window.dragTransfer}))
      }`)
      await wait(target + ".matches('.pane')")
      const drag = (type) => js(`${target}.dispatchEvent(new DragEvent('${type}', {
        bubbles:true, cancelable:true, dataTransfer:window.dragTransfer, clientX:${x}, clientY:${y}
      }))`)
      await drag('dragover')
      await count(`[data-drop=${direction}] > .drop-zone`, 1)
      await drag('drop')
      await js('delete window.dragTransfer')
      await count(`.split.${direction} > .pane.focused > ${frame}`, 1)
      await count('.drop-zone', 0)
      assert.equal(await js("document.querySelector('.focused .tab.is-active').dataset.surface"), editorId)
      await command({ op: 'move', id: editorId, pane, index: 1 })
      await count('.pane', 1)
      await wait(`${target}?.matches('${frame}')`)
    }
    await splitEditor('iframe.editor', 'vertical')
    await wait(`!!document.querySelector('.md-actions [aria-label="Word wrap"]')`)
    const wrap = `document.querySelector('.md-actions [aria-label="Word wrap"]')`
    assert.equal(await js(wrap + '.nextElementSibling.ariaLabel'), 'Refresh document')
    // Drag over the path with real mouse events, then copy without the user's clipboard.
    const opened = path.join(root, 'hello.md')
    assert.equal(await js("document.querySelector('.file-path').value"), opened)
    // Windows profile paths do not fit in the bar. Use that case everywhere.
    await js("document.querySelector('.file-path').style.maxWidth = '120px'")
    await wait("document.querySelector('.file-path').scrollLeft > 0")
    const bar = await js("document.querySelector('.file-path').getBoundingClientRect().toJSON()")
    const y = Math.round(bar.y + bar.height / 2)
    const mouse = (type, x) =>
      win.webContents.sendInputEvent({ type, x: Math.round(x), y, button: 'left', clickCount: 1,
        modifiers: type === 'mouseUp' ? [] : ['leftButtonDown'] })
    mouse('mouseDown', bar.right - 2)
    mouse('mouseMove', bar.x + bar.width / 2)
    // Stay outside the bar until the hidden start has scrolled in.
    const selected = () => js('getSelection().toString()')
    for (let i = 0; i < 200 && (await selected()) !== opened; i++) {
      mouse('mouseMove', bar.x - 40 - (i % 2))
      await delay(50)
    }
    mouse('mouseUp', bar.x - 40)
    assert.equal(await selected(), opened)
    await js(`document.addEventListener('copy', (e) => {
      e.preventDefault()
      window.copiedPath = getSelection().toString()
    }, { once: true })`)
    win.webContents.copy()
    await wait(`window.copiedPath === ${JSON.stringify(opened)}`)
    await js(`document.querySelector('.file-path').style.maxWidth = ''
      getSelection().removeAllRanges()
      delete window.copiedPath`)
    console.log('The editor bar showed the full path and a drag selected it for copying')
    assert.equal(await js(wrap + '.ariaPressed'), 'false')
    await click('Word wrap')
    await wait(wrap + ".ariaPressed === 'true'")
    await button('Markdown Preview')
    await count('iframe.markdown', 1)
    assert.ok(await js('!' + wrap))
    await splitEditor('iframe.markdown', 'horizontal')
    console.log('Dragging across the editor and Markdown preview split right and below, preserving the tab')
    // A short detour in the pane should preserve both live documents.
    const frames = "Array.from(document.querySelectorAll('iframe.editor'), f => f.contentWindow)"
    await js(`window.editorFrames = ${frames}; 0`)
    await command({ op: 'activate', id: terminal })
    await count('.xterm', 1)
    assert.ok(await js("document.querySelectorAll('iframe.editor[hidden]').length === 2"))
    assert.ok(await js("!document.querySelector('.md-actions')"))
    await command({ op: 'activate', id: editorId })
    await count('iframe.markdown:not([hidden])', 1)
    assert.ok(await js(`${frames}.every((f, i) => f === window.editorFrames[i])`))
    await js('delete window.editorFrames')
    // Leaving the workspace releases both frames. Restore the same preview.
    await command({ op: 'activate', id: initial })
    await count('iframe.editor', 0)
    await command({ op: 'activate', id: editorId })
    await count('iframe.markdown', 1)
    const preview = () =>
      win.webContents.mainFrame.frames.find((f) => f.url.endsWith('/markdown.html'))
    const waitForPreview = async (selector, previous) => {
      for (let i = 0; i < 120; i++) {
        const frame = preview()
        if (
          frame &&
          frame !== previous &&
          (await frame.executeJavaScript(`!!document.querySelector('${selector}')`))
        )
          return
        await delay(80)
      }
      assert.fail('Missing Markdown preview element: ' + selector)
    }
    await waitForPreview('.mermaid-chart svg')
    assert.equal(
      await preview().executeJavaScript("document.querySelector('main h1')?.innerText"),
      'Flowmux',
    )
    assert.ok(
      await preview().executeJavaScript(
        "!!document.querySelector('.mermaid-chart svg') && !document.querySelector('main kbd')",
      ),
    )
    await capture('markdown')
    const refresh = async (text) => {
      const file = path.join(root, 'hello.md')
      fs.writeFileSync(file, text)
      // Identical size and mtime would let the background poll skip the second change.
      fs.utimesSync(file, 1700000000, 1700000000)
      await click('Refresh document')
    }
    const previous = preview()
    await refresh([
      '# Preview update', '',
      '| Links |', '| --- |',
      '| [**사이트**](https://example.org/a?x=1&y=2)<br>https://example.org/b |',
      '| [Guide][guide] <a href="#preview-update">Top</a> |', '',
      '[guide]: guide.md "Read guide"', '',
      '<a href="javascript:void(0)">Disabled</a> [Blocked](file:///etc/passwd)',
    ].join('\n'))
    await waitForPreview('main h1', previous)
    assert.equal(
      await preview().executeJavaScript("document.querySelector('main h1')?.innerText"),
      'Preview update',
    )
    assert.deepEqual(await preview().executeJavaScript(
      `Array.from(document.querySelectorAll('main a[href]'), a => [a.textContent, a.getAttribute('href')])`
    ), [
      ['사이트', 'https://example.org/a?x=1&y=2'],
      ['https://example.org/b', 'https://example.org/b'],
      ['Guide', 'guide.md'],
      ['Top', '#preview-update'],
    ])
    assert.ok(await preview().executeJavaScript(
      `!!document.querySelector('td a strong') && !!document.querySelector('td br') &&
        document.querySelector('a[title="Read guide"]').tabIndex === 0 &&
        getComputedStyle(document.querySelector('td a')).textDecorationLine === 'underline'`
    ))
    await button('Edit')
    await count('iframe.markdown', 0)
    const longLine = '# Editor refresh ' + '한글 and English '.repeat(24)
    await refresh(longLine)
    await wait(
      "document.querySelector('iframe.editor').contentDocument?.querySelector('.view-lines')?.textContent.includes('refresh')",
    )
    const rows = "document.querySelector('iframe.editor').contentDocument.querySelectorAll('.view-lines .view-line').length"
    await wait(rows + ' > 1')
    assert.equal(await js(wrap + '.ariaPressed'), 'true')
    await click('Word wrap')
    await wait(rows + ' === 1')
    assert.equal(await js(wrap + '.ariaPressed'), 'false')
    for (const type of ['keyDown', 'keyUp'])
      win.webContents.sendInputEvent({ type, keyCode: 'Z', modifiers: ['alt'] })
    await wait(wrap + ".ariaPressed === 'true'")
    await wait(rows + ' > 1')
    await click('Word wrap')
    await wait(rows + ' === 1')
    assert.equal(fs.readFileSync(path.join(root, 'hello.md'), 'utf8'), longLine)
    console.log('Word wrap survived preview and tab changes, followed Alt+Z and kept the file intact')
    const doc = "document.querySelector('iframe.editor').contentDocument"
    await js(`window.editDoc = ${doc}; 0`)
    await command({ op: 'activate', id: terminal })
    await count('iframe.editor[hidden]', 1)
    fs.writeFileSync(path.join(root, 'hello.md'), '# Changed while hidden')
    await delay(1800)
    const changed = "window.editDoc.querySelector('.view-lines')?.textContent.includes('Changed')"
    assert.ok(!await js(changed))
    await command({ op: 'activate', id: editorId })
    await wait(changed)
    assert.ok(await js(`${doc} === window.editDoc && document.activeElement === document.querySelector('iframe.editor')`))
    await js('delete window.editDoc')
    console.log('The returning editor reused Monaco, restored focus and detected an external edit')
  }
  await require('./editor-ui.cjs')({ win, root, js, wait, capture })
  await click('Close File browser')
  await command({ op: 'activate', id: terminal })
  await count('.xterm', 1)
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'j',ctrlKey:true,shiftKey:true,bubbles:true}))",
  )
  await count('dialog.agent', 1)
  // Add Chat reads the agent's models first; the default fixture model needs an effort.
  await wait("document.querySelectorAll('dialog #chat-effort option').length===3")
  await js(`{const s=document.querySelector('dialog #chat-effort')
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype,'value').set.call(s,'high')
    s.dispatchEvent(new Event('change',{bubbles:true}))}`)
  await wait("document.querySelector('dialog button.ok')?.disabled===false")
  await button('Start Chat')
  await count('.compose', 1)
  if (!process.env.FLOWMUX_MIXED_BENCH) {
    await js(`{
      const field=document.querySelector('.compose textarea')
      field.focus()
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,'BeforeAfter')
      field.dispatchEvent(new Event('input',{bubbles:true}))
      field.setSelectionRange(6,6)
      field.dispatchEvent(new Event('select',{bubbles:true}))
      field.blur()
    }`)
    await command({ op: 'activate', id: editorId })
    await require('./editor-ui.cjs')({ win, root, js, wait, capture, snippet: true })
  }
  const message = "document.querySelector('.compose textarea')"
  const composerKey = (key) =>
    js(
      message +
        ".dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,key:" +
        JSON.stringify(key) +
        '}))',
    )
  if (!process.env.FLOWMUX_MIXED_BENCH) {
    fs.mkdirSync(path.join(root, 'docs', 'api'), { recursive: true })
    fs.writeFileSync(path.join(root, 'docs', 'api', 'intro.md'), '')
    fs.writeFileSync(path.join(root, 'docs', 'guide.md'), '')
    await js(`{
      const field=document.querySelector('.compose textarea')
      field.focus()
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,'설명 @do 부탁해')
      field.setSelectionRange(6,6)
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    await wait("document.querySelector('.mention-menu [aria-selected=true]')?.title==='@docs/'")
    await composerKey('Tab')
    await wait(message + ".value==='설명 @docs/ 부탁해'")
    assert.equal(await js(message + '.selectionStart'), 9)
    await wait("document.querySelector('.mention-menu [aria-selected=true]')?.title==='@docs/'")
    await composerKey('ArrowDown')
    await wait("document.querySelector('.mention-menu [aria-selected=true]')?.title==='@docs/api/'")
    await capture('chat-mentions')
    await composerKey('Enter')
    await wait("document.querySelector('.mention-menu [aria-selected=true]')?.title==='@docs/api/'")
    await composerKey('ArrowUp')
    await composerKey('Tab')
    await wait(
      message + ".value==='설명 @docs/api/intro.md  부탁해' && " + message + '.selectionStart===22',
    )
    await count('.mention-menu', 0)
    await count('.question', 0)
    await js(`{
      const field=document.querySelector('.compose textarea')
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,'@docs/')
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    await composerKey('Escape')
    await delay(250)
    await count('.mention-menu', 0)
    assert.equal(await js(message + '.value'), '@docs/')
    console.log(
      'Korean mid-draft folder and file completion, keyboard navigation and dismissal passed',
    )
  }
  await js(`{
    const field=document.querySelector('.compose textarea')
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,'@hell')
    field.dispatchEvent(new Event('input',{bubbles:true}))
  }`)
  await count('.mention-menu button', 1)
  await js(
    "document.querySelector('.compose textarea').dispatchEvent(new KeyboardEvent('keydown',{key:'Tab',bubbles:true}))",
  )
  await wait("document.querySelector('.compose textarea').value==='@hello.md '")
  await js(`{
    const field=document.querySelector('.compose textarea')
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,'한글 입력')
    field.dispatchEvent(new Event('input',{bubbles:true}))
    field.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',bubbles:true,isComposing:true}))
  }`)
  await count('.question', 0)
  assert.equal(await js("document.querySelector('.compose textarea').value"), '한글 입력')
  const chat = await id()
  await closeChat()
  await wait("document.querySelector('dialog.alert')?.innerText.includes('Unsent messages')")
  await count('dialog .keep', 0)
  assert.equal(await js("document.querySelector('dialog .danger').innerText"), 'Close')
  await cancel()
  await count('dialog', 0)
  assert.equal(await js("document.querySelector('.compose textarea').value"), '한글 입력')
  const compose = async (text) => {
    await js(`{
      const field=document.querySelector('.compose textarea')
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,${JSON.stringify(text)})
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
  }
  await require('./chat-image.cjs')(js, wait)
  await button('Send')
  await count('.question', 1)
  await count('.chat-approval', 1)
  await wait("document.querySelector('.chat-approval pre').innerText.includes('Get-Location')")
  await closeChat()
  await count('dialog .keep', 1)
  assert.equal(await js("document.querySelector('dialog .danger').innerText"), 'Terminate agent')
  await cancel()
  await count('dialog', 0)
  if (cliClose && !process.env.FLOWMUX_MIXED_BENCH) {
    const rejected = assert.rejects(cliClose(), /cancel/i)
    await wait("document.querySelector('dialog.alert')?.innerText.includes('Close chat tab?')")
    await count('dialog .keep', 0)
    assert.equal(await js('document.activeElement.innerText'), 'Cancel')
    assert.equal(
      await js("document.querySelector('dialog.alert button.danger').innerText"),
      'Terminate agent',
    )
    await capture('chat-close')
    await cancel()
    await rejected
    await count('.chat-approval', 1)
    assert.equal(await id(), chat)
    console.log('Cancelling a CLI close kept the active conversation and pending approval')
  }
  await capture('chat-approval')
  await compose('reject steer')
  await click('Send')
  await click('Steer')
  await wait(
    "document.querySelector('.conversation .warning')?.innerText.includes('Turn refused this message')",
  )
  await count('.queued', 1)
  await click('Edit queued message')
  await compose('경로도 함께 표시해 주세요')
  await click('Save queued message')
  await click('Steer')
  await count('[aria-label="Steering"]', 1)
  assert.equal(
    await js('document.querySelector(\'.queued [aria-label="Remove queued message"]\').disabled'),
    true,
  )
  await count('.queued', 0)
  await count('.question', 2)
  await wait(
    "document.querySelector('.transcript').innerText.includes('경로도 함께 표시해 주세요')",
  )
  await count('.chat-approval', 1)
  await capture('chat-steer')
  await button('Allow for this session')
  await wait("document.querySelector('.chat-approval strong')?.innerText==='Allow file changes'")
  await count('.chat-approval .chat-diff .add', 1)
  assert.match(await js("document.querySelector('.chat-approval pre').textContent"), /hello\.md[\s\S]*\n\+ example/)
  await button('Deny')
  await count('.chat-approval fieldset', 2)
  await button('Answer')
  await count('.chat-approval .warning', 1)
  await js(`{
    document.querySelector('.chat-approval input[type=radio]').click()
    const field=document.querySelector('.chat-approval input[type=password]')
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,'local-only-test')
    field.dispatchEvent(new Event('input',{bubbles:true}))
  }`)
  await wait("document.querySelector('.chat-approval input[type=text]').value==='PowerShell'")
  if (!process.env.FLOWMUX_MIXED_BENCH) {
    await command({ op: 'activate', id: terminal })
    await count('.chat-approval', 0)
    await command({ op: 'activate', id: chat })
    await count('.chat-approval fieldset', 2)
    assert.ok(await js("document.querySelector('.chat-approval input[type=radio]').checked"))
    assert.equal(await js("document.querySelector('.chat-approval input[type=text]').value"), 'PowerShell')
    assert.ok(await js("document.querySelector('.chat-approval input[type=password]').value==='local-only-test'"))
  }
  await button('Answer')
  await count('.chat-approval', 0)
  await count('.reply', 1)
  await count('.chat-receipt', 3)
  const decisions = await js(
    "Array.from(document.querySelectorAll('.chat-receipt'), el=>el.innerText)",
  )
  assert.match(decisions[0], /Get-Location[\s\S]*Allow for this session/)
  assert.match(decisions[1], /Deny/)
  assert.match(decisions[2], /PowerShell[\s\S]*••••••/)
  assert.doesNotMatch(decisions.join(' '), /local-only-test/)
  await capture('chat-decisions')
  await wait("document.querySelector('.chat-context')?.innerText==='11%'")
  assert.match(await js("document.querySelector('.chat-context').title"), /100 in · 12 out/)
  await wait("document.querySelector('.chat-time')?.innerText.startsWith('Took ')")
  await count('.reply h2', 1)
  await count('.reply .code-copy', 1)
  await count('.reply [aria-label="Copy response"]', 1)
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'f',ctrlKey:true,bubbles:true}))",
  )
  await count('.chat-find', 1)
  await click('Close search')
  await count('[aria-label="Fork from here"]', 1)
  if (!process.env.FLOWMUX_MIXED_BENCH) {
    await compose('보존할 초안')
    await js(message + '.setSelectionRange(0,0)')
    await composerKey('ArrowUp')
    await wait(message + ".value==='경로도 함께 표시해 주세요'")
    await composerKey('ArrowDown')
    await wait(message + ".value==='보존할 초안' && " + message + '.selectionStart===0')
  }
  await compose('Wait for Stop')
  await button('Send')
  await wait("document.querySelector('.chat-approval pre')?.innerText.includes('Get-Date')")
  const firstQueued = () => js("document.querySelector('.queued span').innerText")
  await compose('Later draft')
  await click('Send')
  await count('.queued', 1)
  await compose('/compact')
  await click('Send')
  await count('.queued', 2)
  await click('Move queued message down')
  await wait("document.querySelector('.queued span').innerText==='/compact'")
  await js('document.querySelectorAll(\'[aria-label="Move queued message up"]\')[1].click()')
  await wait("document.querySelector('.queued span').innerText==='Later draft'")
  await count('[aria-label="Send next"]', 1)
  await count('[aria-label="Steer"]', 1)
  await click('Send next')
  await wait("document.querySelector('.queued span').innerText==='/compact'")
  await click('Remove queued message')
  await count('.queued', 1)
  await compose('Unsent draft')
  await click('Edit queued message')
  await wait("document.querySelector('.compose textarea').value==='Later draft'")
  await compose('Discard edit')
  await js(
    "document.querySelector('.compose textarea').dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true}))",
  )
  await wait("document.querySelector('.compose textarea').value==='Unsent draft'")
  assert.equal(await firstQueued(), 'Later draft')
  await click('Edit queued message')
  await compose('Later message')
  await click('Save queued message')
  await wait("document.querySelector('.compose textarea').value==='Unsent draft'")
  assert.equal(await firstQueued(), 'Later message')
  await compose('')
  await count('[aria-label="Stop"]', 1)
  await count('.chat-spinner', 1)
  await capture('chat-queue')
  // Escape closes an open menu first, then stops the turn and keeps the draft.
  const escape = (init = '') =>
    js(
      message +
        ".dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true" + init + '}))',
    )
  await compose('/')
  await wait("document.querySelectorAll('.compose [role=option]').length>0")
  await escape()
  await count('.compose [role=option]', 0)
  await escape(',repeat:true')
  await delay(250)
  await count('.chat-spinner', 1)
  await compose('Kept draft')
  await escape()
  await count('.chat-spinner', 0)
  assert.equal(await js(message + '.value'), 'Kept draft')
  await compose('')
  await count('.chat-approval', 0)
  await count('.chat-spinner', 0)
  await wait("document.querySelector('.chat-time')?.innerText.startsWith('Stopped · ')")
  await count('.chat-recovery button', 1)
  assert.equal(await js("document.querySelector('.chat-recovery button').innerText"), 'Continue')
  assert.equal(await js("document.querySelector('.chat-recovery button').disabled"), false)
  await wait("document.querySelector('.chat-queue small').innerText==='1 queued · Paused'")
  assert.equal(await js("document.querySelectorAll('.reply').length"), 1)
  await click('Send now')
  await count('.queued', 0)
  await count('[aria-label="Fork from here"]', 2)
  await wait(
    "document.querySelector('.transcript').innerText.includes('Session approval retained · Interrupted')",
  )
  assert.ok(
    !(await js("document.querySelector('.transcript').innerText.includes('Discard stale event')")),
  )
  const persisted = fs.readFileSync(
    path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'chat-history.json'),
    'utf8',
  )
  assert.ok(!persisted.includes('Wait for Stop'))
  const journal = require('../transcript-store.cjs').transcript(process.env.FLOWMUX_DESKTOP_PROFILE, 'test-session')
  assert.ok(journal.some(row => row.receiptOnly && row.outcome === 'Stopped'))
  assert.ok(!JSON.stringify(journal).includes('Wait for Stop'))
  const history = JSON.parse(persisted)['test-session']
  assert.equal(history.length, 5)
  assert.equal(history[0].checkpoint, 'test-turn')
  assert.equal(history[1].steered, true)
  assert.equal(history[1].body, '경로도 함께 표시해 주세요')
  assert.ok(!persisted.includes('reject steer'))
  console.log(
    'Same Codex process retained session approval, interrupted one turn and kept its queue',
  )
  await wait("document.querySelector('.chat-context')?.innerText==='20%'")
  assert.match(
    await js("document.querySelector('.chat-context').title"),
    /41k of 200k tokens\nThis chat · 41k in · 43 out/,
  )
  await capture('fork-prompt')
  await count('.agents-bar, .usage-strip .people', 0)
  await click('Agents bar')
  await count('.agents-bar .agent-entry', 1)
  await count('.usage-strip .people', 0)
  await wait("document.querySelector('.agents-bar .agent-label small')?.innerText.endsWith(' tokens')")
  await capture('agents-bar-on')
  await click('Agents bar')
  await count('.agents-bar, .usage-strip .people', 0)
  await count('.agents .agent-entry', 1)
  // The summary names the agent's own model, level, speed and access, as GTK's does.
  await wait(
    "document.querySelector('.chat-settings').innerText.includes('GPT Test · high · Fast')",
  )
  await click('Chat settings')
  await wait("document.querySelector('dialog')?.innerText.includes('Continue in a terminal')")
  await capture('chat-settings')
  await wait("document.querySelector('[aria-label=\"Reasoning intensity · high\"]')?.ariaChecked === 'true'")
  await button('low')
  await wait("document.querySelector('.chat-settings').innerText.includes('GPT Test · low')")
  await click('Chat settings')
  await button('Plan')
  await wait("document.querySelector('.chat-settings').innerText.includes('Plan')")
  await click('Chat settings')
  await button('Fork conversation')
  await count('.tab', 4)
  await wait(
    "document.querySelector('.reply')?.innerText.includes('Flowmux desktop integration test')",
  )
  await wait("document.querySelector('.chat-settings').innerText.includes('Plan')")
  const branch = await id()
  assert.notEqual(branch, chat)
  await click('Session Flow')
  await count('.flow-canvas line', 1)
  await capture('fork')
  await js("document.querySelector('.flow-canvas button[data-id=test-session]').click()")
  await wait("document.querySelector('.tab.is-active').dataset.surface===" + JSON.stringify(chat))
  await command({ op: 'close', id: branch })
  await count('.tab', 3)
  await wait("!!document.querySelector('.flow-canvas button[data-live=false]')")
  await js("document.querySelector('.flow-canvas button[data-live=false]').click()")
  await count('.tab', 4)
  await wait(
    "document.querySelector('.reply')?.innerText.includes('Flowmux desktop integration test')",
  )
  await command({ op: 'close', id: await id() })
  await count('.tab', 3)
  await click('Session Flow')
  await command({ op: 'activate', id: chat })
  await count('.chat-settings', 1)
  await click('Chat settings')
  await button('Hand off to another agent')
  await wait(
    "Array.from(document.querySelectorAll('button')).some(b=>b.innerText.trim()==='Antigravity')",
  )
  await button('Claude Code')
  await count('.tab', 4)
  await wait(
    "document.querySelector('.compose textarea')?.value.includes('Continue this conversation')",
  )
  await button('Send')
  await count('.chat-approval input[type=checkbox]', 3)
  await js(
    "Array.from(document.querySelectorAll('.chat-approval input[type=checkbox]')).slice(0,2).forEach(c=>c.click())",
  )
  await wait("document.querySelector('.chat-approval input[type=text]').value==='Windows, Linux'")
  assert.ok(
    await js(`Array.from(document.querySelectorAll('.chat-approval fieldset label')).every(label=>{
    const check=label.querySelector('input').getBoundingClientRect()
    const text=label.querySelector('span').getBoundingClientRect()
    return check.width<=18 && text.left-check.right<16 && text.height<30
  })`),
  )
  await compose('Linux도 확인해 주세요')
  await click('Send')
  await click('Steer')
  await count('.queued', 0)
  await wait("document.querySelector('.transcript').innerText.includes('Linux도 확인해 주세요')")
  await capture('claude-question')
  if (process.env.FLOWMUX_TEST_AUTO_ALLOW) {
    await click('Options')
    await selectClaude()
    await button('Close')
    await count('.chat-approval input[type=checkbox]', 3)
    assert.equal(preferences().desktop_chat_auto_allow_opt_in, true)
  }
  await button('Answer')
  await count('.approval-plan h2', 1)
  await capture('claude-plan')
  await button('Keep planning')
  if (!process.env.FLOWMUX_TEST_AUTO_ALLOW) {
    await wait("document.querySelector('.chat-approval strong')?.innerText==='Allow Bash'")
    await button('Allow once')
  }
  await wait("document.querySelector('.reply')?.innerText.includes('한글 응답')")
  await count('[aria-label="Stop"]', 0)
  assert.match(
    await js("document.querySelector('.chat-context').title"),
    /41k of 200k tokens\nThis chat · 3 in · 2 out · \$0.0030/,
  )
  assert.ok(
    !fs
      .readFileSync(path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'chat-history.json'), 'utf8')
      .includes('local-only-test'),
  )
  // A replay of the same turn after account lookup recovers must not
  // create a second charge in the account panel.
  const ledger = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'account-usage.json')
  const beforeReplay = fs.readFileSync(ledger, 'utf8')
  post({
    chat: await id(),
    sessionId: 'aaaa0000-aaaa-4444-8888-dddddddddddd',
    turn: {
      usageId: 'a84f2bae-241c-432f-8898-410d3033d459',
      prompt: 'Replay',
      answer: '한글 응답',
    },
    stats: { owner: 'replayed', usage: { input_tokens: 3, output_tokens: 2, cost: 0.003 } },
  })
  assert.equal(fs.readFileSync(ledger, 'utf8'), beforeReplay)
  // Provider usage reads only these fixtures: no keychain, login or network.
  const plans = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'plan-limits')
  const put = (name, text, mode) => {
    fs.mkdirSync(path.dirname(path.join(plans, name)), { recursive: true })
    fs.writeFileSync(path.join(plans, name), text, mode && { mode })
  }
  put('.credentials.json', JSON.stringify({ claudeAiOauth: { accessToken: 'fixture' } }))
  const later = Math.floor(Date.now() / 1000) + 3 * 3600 + 600
  const now = new Date().toISOString()
  const day = new Date().toLocaleDateString('sv')
  put(
    'claude-usage.json',
    JSON.stringify({
      five_hour: { utilization: 12.4, resets_at: later },
      seven_day: { utilization: 35 },
    }),
  )
  // Repeated message IDs count once; other days and other entries do not count.
  const assistant = (id, timestamp, input) =>
    JSON.stringify({
      type: 'assistant',
      timestamp,
      message: {
        id,
        usage: { input_tokens: input, output_tokens: 100, cache_read_input_tokens: 50 },
      },
    })
  put(
    'projects/sample/session.jsonl',
    [
      assistant('m1', now, 1000),
      assistant('m1', now, 1000),
      assistant('m2', now, 350),
      assistant('m3', '2000-01-01T00:00:00Z', 9999),
      JSON.stringify({ type: 'user', timestamp: now }),
    ].join('\n'),
  )
  put(
    '.gemini/tmp/project/chats/session-1.jsonl',
    [
      JSON.stringify({ $set: { messages: [] } }),
      JSON.stringify({
        id: 'g1',
        type: 'gemini',
        timestamp: now,
        model: 'gemini-pro',
        tokens: { total: 700 },
      }),
      // The latest message is appended again as it grows.
      JSON.stringify({
        id: 'g1',
        type: 'gemini',
        timestamp: now,
        model: 'gemini-pro',
        tokens: { total: 900 },
      }),
    ].join('\n'),
  )
  put(
    'codex.js',
    'require("readline").createInterface({input:process.stdin}).on("line",l=>{const q=JSON.parse(l);if(q.id===1)console.log(JSON.stringify({id:1,result:{rateLimits:{primary:{usedPercent:40,windowDurationMins:300,resetsAt:' +
      later +
      '},secondary:{usedPercent:7,windowDurationMins:10080}}}}));if(q.id===2)console.log(JSON.stringify({id:2,result:{summary:{lifetimeTokens:2500000},dailyUsageBuckets:[{startDate:"' +
      day +
      '",tokens:1250}]}}))})',
  )
  put(
    'agy.js',
    'console.log(process.argv.includes("--version")?"agy 1.2.0":JSON.stringify({status:"SUCCESS",command:{name:"usage",data:{groups:[{name:"Gemini Models",buckets:[{id:"g-weekly",window:"weekly",remaining_fraction:0.25}]}]}}}))',
  )
  put('.gemini/antigravity-cli/antigravity-oauth-token', 'fixture')
  // Gemini CLI reports quotas only in its /model picker, read in a terminal.
  if (process.platform !== 'win32')
    put(
      'gemini',
      '#!/bin/sh\n[ -t 1 ] || exit 3\nprintf "Model usage\\n\\nPro   ▬▬▬  30%%  Resets: 1:00 AM (2h)\\n\\n(Press Esc to close)\\n"\nsleep 20\n',
      0o755,
    )
  // The fixture runs on this Electron binary in Node mode.
  for (const name of ['codex', 'agy'])
    if (process.platform === 'win32')
      put(
        name + '.cmd',
        '@set ELECTRON_RUN_AS_NODE=1\r\n@"' + process.execPath + '" "%~dp0' + name + '.js" %*\r\n',
      )
    else
      put(
        name,
        '#!/bin/sh\nELECTRON_RUN_AS_NODE=1 exec ' +
          JSON.stringify(process.execPath) +
          ' "${0%/*}/' +
          name +
          '.js" "$@"\n',
        0o755,
      )
  process.env.FLOWMUX_TEST_PLAN_LIMITS = plans
  if (!windows && !process.env.FLOWMUX_MIXED_BENCH) {
    const workspace = () => js("document.querySelector('.workspace.active').dataset.workspace")
    const previous = await workspace()
    const before = await js("document.querySelectorAll('.workspace').length")
    await command({ op: 'launch', team: true, cwd: root })
    await count('.workspace', before + 1)
    const team = await workspace()
    assert.notEqual(team, previous)
    await command({ op: 'select', workspace: previous })
    const dir = path.join(plans, 'flowmux', 'team-usage')
    for (let n = 0; n < 200 && (!fs.existsSync(dir) || fs.readdirSync(dir).length < 2); n++)
      await delay(50)
    const files = fs.readdirSync(dir).sort()
    assert.equal(files.length, 2)
    const snapshots = files.map((file) => JSON.parse(fs.readFileSync(path.join(dir, file))))
    assert.deepEqual(
      snapshots.map((s) => [s.agent, s.windows[0].used_percent, s.windows[0].resets_at]),
      [
        ['claude', 12.4, later],
        ['codex', 40, later],
      ],
    )
    await command({ op: 'closeWorkspace', workspace: team })
    await count('.workspace', before)
    assert.equal(await workspace(), previous)
    console.log('Background Team received profile-scoped limits before opening AI usage')
  }
  await click('AI usage')
  const accounts = "document.querySelector('.usage-popover > .row strong')?.title"
  await wait(accounts + "?.includes('claude')")
  assert.match(await js(accounts), /codex/)
  assert.doesNotMatch(await js(accounts), /replayed/)
  await count('.account-usage', 0)
  await wait("document.querySelector('.plan-limits')?.innerText.includes('Weekly')")
  await wait(`(() => {
    const panel = document.querySelector('.usage-popover:popover-open')?.getBoundingClientRect()
    const anchor = document.querySelector('[aria-label="AI usage"]').getBoundingClientRect()
    return panel && panel.width === 360 && panel.bottom <= anchor.top && panel.top >= 0
  })()`)
  await capture('usage-popover')
  await wait("document.querySelector('.plan-limits [data-provider=Codex] progress')?.value===40")
  const usage = await js("document.querySelector('.plan-limits').innerText")
  assert.match(
    usage,
    /Claude\s+Tokens \d\d:\d\d\s+Limits \d\d:\d\d\s+Tokens today 1\.6K\s+5 hours\s*12\.4%\s*3h \d\dm · Resets (today at|at \d\d\/\d\d) \d\d:\d\d/,
  )
  assert.match(
    usage,
    /Codex\s+Tokens \d\d:\d\d\s+Limits \d\d:\d\d\s+Tokens today 1\.3K\s+Lifetime tokens 2\.5M\s+5 hours\s*40%\s*3h \d\dm/,
  )
  assert.match(usage, /Weekly\s*7%/)
  assert.match(
    usage,
    /Gemini CLI\s+Tokens \d\d:\d\d\s+(?:Limits \d\d:\d\d\s+)?Tokens today 900\s+gemini-pro · 900 tokens today/,
  )
  if (process.platform !== 'win32') {
    assert.match(usage, /Antigravity\s+Limits \d\d:\d\d\s+Weekly · Gemini Models\s*75%/)
    assert.match(usage, /Model quota · Pro\s*30%/)
  }
  const pin = "document.querySelector('.plan-limits [data-provider=Codex] .tool')"
  const meter = '.usage-strip [data-provider=Codex] progress'
  await wait(`document.querySelector('${meter}')?.value === 40`)
  const providers = ['Claude', 'Codex', ...(windows ? [] : ['Antigravity']), 'Gemini CLI']
  for (const root of ['.usage-strip', '.plan-limits'])
    assert.deepEqual(
      await js(`Array.from(document.querySelectorAll('${root} > [data-provider]'), el => el.dataset.provider)`),
      providers,
    )
  await count('.usage-strip :is(img, .emblem)', providers.length)
  const meters = await js(`Array.from(document.querySelectorAll('.usage-strip progress'), el =>
    [el.nextElementSibling.innerText.split(' · ')[0], el.offsetWidth, el.offsetHeight, getComputedStyle(el).accentColor])`)
  assert.deepEqual(meters.slice(0, 4), [
    ['12%(5h)', 54, 4, 'rgb(217, 119, 87)'],
    ['35%(All 1W)', 54, 4, 'rgb(217, 119, 87)'],
    ['40%(5h)', 54, 4, 'rgb(122, 157, 255)'],
    ['7%(1W)', 54, 4, 'rgb(122, 157, 255)'],
  ])
  if (!windows) {
    assert.deepEqual(meters.slice(4).map(([label]) => label), ['75%(Gemini 1W)', '30%(Pro)'])
    assert.equal(meters[4][3], meters[5][3])
  }
  const originalClaude = fs.readFileSync(path.join(plans, 'claude-usage.json'))
  const originalCodex = fs.readFileSync(path.join(plans, 'codex.js'))
  put('claude-usage.json', JSON.stringify({
    five_hour: null, seven_day: null, extra_usage: { utilization: null }, spend: { percent: '54' },
  }))
  put('codex.js', `
    console.log(JSON.stringify({id:1,result:{rateLimits:{
      primary:null, secondary:null, limitName:'Team pool', individualLimit:{remainingPercent:'40.0'}
    }}}))
  `)
  await click('Refresh usage')
  await wait("document.querySelector('.usage-strip')?.innerText.includes('54%(Limit)')")
  await wait("document.querySelector('.usage-strip')?.innerText.includes('60%(Limit)')")
  await count('.usage-strip > [data-provider]', providers.length)
  assert.match(await js("document.querySelector('.plan-limits').innerText"), /Team pool/)
  await capture('enterprise-usage')
  put('claude-usage.json', originalClaude)
  put('codex.js', originalCodex)
  await click('Refresh usage')
  await wait(`document.querySelector('${meter}')?.value === 40`)
  console.log('Enterprise usage without session or weekly windows passed')
  assert.equal(await js(pin + '.ariaPressed'), 'true')
  await js(pin + '.click()')
  await wait(`![...document.querySelectorAll('${meter}')].some(m => m.value === 40)`)
  await count('.usage-strip [data-provider=Claude] progress', 2)
  await click('Show bar')
  await count('.usage-strip', 0)
  await click('Show bar')
  await count('.usage-strip [data-provider=Claude] progress', 2)
  await js(pin + '.click()')
  await wait(`document.querySelector('${meter}')?.value === 40`)
  await count('.usage-strip [data-provider=Codex] progress', 2)
  console.log('Automatic usage windows, unpin, hide, show and re-pin passed')
  const anchorPoint = await js(
    '(() => { const r = document.querySelector(\'[aria-label="AI usage"]\').getBoundingClientRect();return {x:Math.round(r.left+r.width/2), y:Math.round(r.top+r.height/2)} })()',
  )
  for (const type of ['mouseDown', 'mouseUp'])
    win.webContents.sendInputEvent({ type, button: 'left', clickCount: 1, ...anchorPoint })
  await count('.usage-popover', 0)
  const toggleUsage = () =>
    js(
      "document.dispatchEvent(new KeyboardEvent('keydown',{key:'u',code:'KeyU',altKey:true,ctrlKey:flowmux.platform!=='darwin',metaKey:flowmux.platform==='darwin',cancelable:true,bubbles:true}))",
    )
  await toggleUsage()
  await count('.usage-popover:popover-open', 1)
  await toggleUsage()
  await count('.usage-popover', 0)
  await command({ op: 'close', id: await id() })
  await command({ op: 'activate', id: chat })
  await count('.tab', 3)
  await count('.agent-entry', 1)
  await click('Agent sessions')
  await click('Session Flow')
  await capture('chat')
  await sample('chat')
  await click('Fork from here')
  await count('.tab', 4)
  await count('.reply', 1)
  await wait(
    "document.querySelector('.reply').innerText.includes('Flowmux desktop integration test')",
  )
  assert.ok(
    !(await js("document.querySelector('.transcript').innerText.includes('Later message')")),
  )
  assert.equal(await js("document.querySelector('.compose textarea').value"), '')
  await wait(
    '!!document.querySelector(\'.flow-canvas button[data-id="cccccccc-aaaa-4444-8888-dddddddddddd"]\')',
  )
  await wait(
    "document.querySelector('.transcript').innerText.includes('경로도 함께 표시해 주세요')",
  )
  await count('.question', 2)
  await capture('fork-earlier')
  console.log('Codex and Claude steer, rejection, command fallback and checkpoint history passed')
  await command({ op: 'close', id: await id() })
  await command({ op: 'activate', id: chat })
  await count('.tab', 3)
  await count('.reply', 2)
  await click('AgentOffice')
  await count('dialog .office-map .teammate', 1)
  await js("document.querySelector('.office-sign').click()")
  await count('.office-header button', 1)
  const imageStatus = await js(`(async()=>{
    const room=document.querySelector('.office-room')
    const rendered=room.querySelector('.office-canvas')
    return rendered?.width>200&&room.clientHeight>200&&document.querySelector('.teammate').clientHeight>20
  })()`)
  assert.equal(imageStatus, true)
  await capture('office')
  assert.ok(await js("document.querySelector('.office-name').innerText.length>0"))
  await js("document.querySelector('.teammate').click()")
  await count('dialog', 0)
  assert.equal(await id(), chat)
  await click('AgentOffice')
  await count('.office-room', 1)
  await js("document.dispatchEvent(new KeyboardEvent('keydown',{key:'o',ctrlKey:true,altKey:true,bubbles:true}))")
  await count('dialog', 0)
  await compose('Wait for Stop')
  await click('Send')
  await count('.chat-approval', 1)
  await compose('wrong turn')
  await click('Send')
  await click('Steer')
  await wait(
    "document.querySelector('.conversation [role=alert]')?.innerText.includes('Delivery is unconfirmed')",
  )
  await count('[aria-label="Send now"]', 1)
  await count('.chat-spinner', 0)
  assert.equal(await firstQueued(), 'wrong turn')
  await click('Remove queued message')
  await count('.conversation [role=alert]', 0)
  await count('.office-room', 0)
  await click('Close Agent sessions')
  await click('Session Flow')
  const previousViews = new Set(win.contentView.children)
  await click('Add browser tab')
  await count('.web-pane', 1)
  await wait("document.querySelector('.blank-page img')?.naturalWidth>0")
  await capture('new-browser')
  await click('Bookmarks')
  await wait("document.querySelector('.bookmark-list')?.innerText.includes('No bookmarks yet')")
  assert.ok(await js("document.querySelector('dialog.bookmarks button').disabled"))
  await cancel()
  await count('dialog', 0)
  const server = require('node:http').createServer((req, res) => {
    if (['/sample.txt', '/partial.txt'].includes(req.url)) {
      res.writeHead(200, {
        'content-type': 'application/octet-stream',
        'content-disposition': 'attachment; filename="' + req.url.slice(1) + '"',
        'content-length': req.url === '/sample.txt' ? 7 : 65536,
      })
      if (req.url === '/sample.txt') res.end('Flowmux')
      else res.write(Buffer.alloc(24576))
      return
    }
    res.writeHead(200, { 'content-type': 'text/html' })
    res.end('<title>Local Flowmux fixture</title><h1>Local page</h1><p>Local section</p>')
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  try {
    const url = 'http://127.0.0.1:' + server.address().port + '/'
    // The blank-page UI can appear before the native view is attached.
    // Enable painting before the first navigation in this hidden window.
    const child = () => win.contentView.children.find((c) => c.webContents && !previousViews.has(c))
    for (let i = 0; !child() && i < 220; i++) await delay(50)
    const target = child()?.webContents
    assert.ok(target, 'New browser child attached to the window')
    target.setBackgroundThrottling(false)
    // Typed without a scheme, a loopback address opens over HTTP as in GTK.
    await js(
      "document.querySelector('.web-pane input').value=" +
        JSON.stringify('127.0.0.1:' + server.address().port) +
        ";document.querySelector('.web-pane form').requestSubmit()",
    )
    const page = () => win.contentView.children.find((c) => c.webContents?.getURL() === url)
    for (let n = 0; n < 220 && page()?.webContents.getTitle() !== 'Local Flowmux fixture'; n++)
      await delay(50)
    assert.equal(target.getURL(), url, 'Loopback navigation committed')
    assert.equal(page()?.webContents.getTitle(), 'Local Flowmux fixture')
    assert.equal(
      await page().webContents.executeJavaScript('typeof window.flowmux+typeof require'),
      'undefinedundefined',
    )
    await wait("!document.querySelector('.blank-page')")
    page().webContents.invalidate()
    await delay(300)
    assert.ok(page().getVisible())
    await click('Bookmarks')
    await wait("!!document.querySelector('dialog.bookmarks button:enabled')")
    await button('Bookmark this page')
    await count('.bookmark-entry', 1)
    await wait("document.querySelector('.bookmark-entry span').innerText==='Local Flowmux fixture'")
    const underlay = async () => {
      await count('.page-underlay', 1)
      assert.equal(page().getVisible(), false)
      assert.ok(
        await js(`(()=>{
        const src=document.querySelector('.page-underlay')
        const canvas=document.createElement('canvas')
        canvas.width=src.videoWidth||src.width
        canvas.height=src.videoHeight||src.height
        canvas.getContext('2d').drawImage(src,0,0)
        const pixels=canvas.getContext('2d').getImageData(0,0,Math.min(canvas.width,360),Math.min(canvas.height,130)).data
        return canvas.width*canvas.height <= 1510000 && pixels.some((p,i)=>i%4===0&&p>240)&&pixels.some((p,i)=>i%4===0&&p<35)
      })()`),
      )
    }
    await underlay()
    await capture('bookmarks')
    await button('Bookmark this page')
    await wait("!!document.querySelector('.bookmark-entry:enabled')")
    await count('.bookmark-entry', 1)
    await js("document.querySelector('.bookmark-entry').click()")
    await count('dialog', 0)
    await count('.page-underlay', 0)
    assert.ok(page().getVisible())
    await delay(300)
    page().webContents.focus()
    await page().webContents.executeJavaScript(
      "const input=document.createElement('input');document.body.appendChild(input);input.focus()",
    )
    await page().webContents.insertText('Flowmux')
    assert.equal(
      await page().webContents.executeJavaScript('document.activeElement.value'),
      'Flowmux',
    )
    await page().webContents.executeJavaScript('document.activeElement.remove()')
    page().webContents.invalidate()
    await delay(120)
    // Keep the native Save As dialog out of this hidden test window. Only
    // this temporary profile's two fixed loopback responses have a test path.
    const wc = page().webContents
    const save = (file) => {
      wc.session.once('will-download', (event, item, source) => {
        if (source !== wc || item.getURL() !== url + file) return event.preventDefault()
        item.setSavePath(path.join(root, file))
      })
      wc.downloadURL(url + file)
    }
    await click('Downloads')
    await wait("document.querySelector('.download-list')?.innerText.includes('No downloads yet')")
    await underlay()
    await cancel()
    await count('dialog', 0)
    page().webContents.invalidate()
    await delay(120)
    save('sample.txt')
    await click('Downloads')
    await wait("document.querySelector('.download-file small')?.innerText==='Complete'")
    assert.equal(fs.readFileSync(path.join(root, 'sample.txt'), 'utf8'), 'Flowmux')
    assert.ok(await js("!document.querySelector('.download-file').disabled"))
    save('partial.txt')
    await count('.download-row', 2)
    await wait("document.querySelector('.download-file progress')?.value===0.375")
    assert.ok(
      await js(`Array.from(document.querySelectorAll('.download-file')).every(b =>
      b.lastElementChild.getBoundingClientRect().top >= b.firstElementChild.getBoundingClientRect().bottom)`),
    )
    await underlay()
    page().webContents.setBackgroundThrottling(true)
    await capture('downloads')
    await button('Clear all')
    await count('.download-row', 1)
    assert.ok(fs.existsSync(path.join(root, 'sample.txt')))
    await click('Cancel download')
    await wait("document.querySelector('.download-file small')?.innerText==='Cancelled'")
    await click('Remove from list')
    await count('.download-row', 0)
    await cancel()
    await count('dialog', 0)
    const size = win.getSize()
    win.setSize(660, 610)
    await count('.web-pane [aria-label=Bookmarks]', 0)
    await count('.web-pane [aria-label="Import cookies for this site"]', 1)
    await count('.web-pane [aria-label=Downloads]', 0)
    await click('Browser tools')
    await count('dialog.menu', 1)
    await button('Downloads')
    await count('dialog.downloads', 1)
    await cancel()
    await count('dialog', 0)
    await click('Browser tools')
    await count('dialog.menu', 1)
    await button('Bookmarks')
    await count('.bookmark-entry', 1)
    await click('Remove bookmark')
    await wait("document.querySelector('.bookmark-list')?.innerText.includes('No bookmarks yet')")
    await cancel()
    await count('dialog', 0)
    win.setSize(...size)
    await count('.web-pane [aria-label=Bookmarks]', 1)
    await click('Browser tools')
    await wait("!!document.querySelector('dialog [role=menuitem]')")
    await js(
      "Array.from(document.querySelectorAll('dialog [role=menuitem]')).find(b=>b.innerText.startsWith('Find in page')).click()",
    )
    await count('.web-pane [role=search]', 1)
    await js(`{
      const input=document.querySelector('.web-pane [role=search] input')
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,'Local')
      input.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    const results = "document.querySelector('.web-pane [role=status]').innerText"
    await wait(results + "==='1 / 2'")
    await click('Next match')
    await wait(results + "==='2 / 2'")
    await click('Previous match')
    await wait(results + "==='1 / 2'")
    await click('Close find')
    const pageKey = (keyCode) =>
      page().webContents.sendInputEvent({
        type: 'keyDown',
        keyCode,
        modifiers: [process.platform === 'darwin' ? 'meta' : 'control'],
      })
    const modifier = process.platform === 'darwin' ? 'Cmd' : 'Ctrl'
    const hover = require('./hover.cjs')
    await hover(win.webContents, js, wait, '.web-pane [aria-label="Reload"]', 'Reload (' + modifier + '+R)')
    pageKey('L')
    await wait("document.activeElement.getAttribute('aria-label')==='Address'")
    page().webContents.focus()
    pageKey('F')
    await count('.web-pane [role=search]', 1)
    await click('Close find')
    pageKey('-')
    await wait("document.querySelector('.web-pane [aria-label=\"Reset page zoom\"]')?.innerText==='90%'")
    assert(Math.abs(page().webContents.getZoomFactor() - 0.9) < 0.001)
    await js("window.flowmux.service({op:'options',options:{zoom_percent:150}})")
    assert(Math.abs(page().webContents.getZoomFactor() - 1.35) < 0.001)
    pageKey('0')
    await wait('!document.querySelector(\'.web-pane [aria-label="Reset page zoom"]\')')
    assert(Math.abs(page().webContents.getZoomFactor() - 1.5) < 0.001)
    await js("window.flowmux.service({op:'options',options:{zoom_percent:100}})")
    assert(Math.abs(page().webContents.getZoomFactor() - 1) < 0.001)
    await sample('browser')
    await click('Options')
    await delay(150)
    assert.ok(!page().getVisible())
    await cancel()
    await command({ op: 'activate', id: terminal })
    await count('.xterm', 1)
    await count('.tab', 4)
    await delay(500)
    assert.equal(paths.get(terminal), root)
    if (!process.env.FLOWMUX_MIXED_BENCH) {
      await command({ op: 'activate', id: editorId })
      await require('./editor-ui.cjs')({ win, root, js, wait, capture, cliClose, unsaved: true })
    }
    await command({ op: 'activate', id: initial })
    await count('.tab', 1)
  } finally {
    server.close()
  }
  console.log(
    'Options, theme, shortcuts, worktrees, files, Monaco, chat fixture, sessions, usage and sandboxed browser passed',
  )
}
