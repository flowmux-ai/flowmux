// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')

module.exports = async ({ win, js, wait, count, click, post, paths, state, button }) => {
  const profile = process.env.FLOWMUX_DESKTOP_PROFILE
  const saved = () => JSON.parse(fs.readFileSync(path.join(profile, 'options.json')))
  const set = async (name, value) => {
    const field = `document.querySelector('.opt-fields [name="${name}"]')`
    await wait(field + '?.disabled===false')
    await js(`{
      const el=${field}, value=${JSON.stringify(value)}
      if (el.type==='checkbox') {
        if(el.checked!==value) el.click()
      } else {
        Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el),'value').set.call(el,value)
        el.dispatchEvent(new Event(el.tagName==='SELECT'?'change':'input',{bubbles:true}))
        el.dispatchEvent(new FocusEvent('focusout',{bubbles:true}))
      }
    }`)
    await wait(
      `${field}?.${typeof value === 'boolean' ? 'checked' : 'value'}===${JSON.stringify(typeof value === 'boolean' ? value : String(value))}`,
    )
  }
  const change = async (name, value) => {
    await click('Options')
    await set(name, value)
    await button('Close')
    await count('dialog', 0)
  }
  await count('.xterm-screen', 1)
  const id = paths.keys().next().value
  const checkLimit = async (id, lines) => {
    await js('delete document.documentElement.dataset.rows')
    post({ id, bytes: Buffer.from('History check\r\n'.repeat(lines + 200)), fixture: 'last' })
    await wait('document.documentElement.dataset.rows !== undefined')
    assert.equal(await js('Number(document.documentElement.dataset.rows)'), lines)
  }
  if (!process.env.FLOWMUX_TEST_REOPEN)
    await require('./wheel-ui.cjs')({ win, js, wait, post, id, change })

  const windows = process.platform === 'win32'
  const values = {
    font_size: 12,
    zoom_percent: 108,
    chat_text_percent: 125,
    chat_line_height_percent: 180,
    focus_border_auto: false,
    focus_border_color: '#abcdef',
    focus_border_opacity: 60,
    default_browser_engine: 'custom',
    default_browser_engine_name: 'qa-test',
    persist_browser_session: false,
    auto_resume_agent_sessions: false,
    restore_terminal_scrollback: false,
    scrollback_lines: 1500,
    terminal_wheel_scroll_multiplier: 2.5,
    terminal_minimap_enabled: false,
    terminal_minimap_width: 65,
    terminal_minimap_opacity: 78,
    ...(windows ? { shell_preset: 'cmd' } : { default_shell: '/bin/sh' }),
    ...(process.platform === 'linux' && {
      process_isolation: 'off',
      child_oom_score_adj: 300,
      pane_memory_high: '2G',
      pane_memory_max: '4G',
    }),
    system_notifications_enabled: false,
    agent_bar_mode: true,
    agent_notification_target: 'both',
    usage_bar_enabled: false,
    editor_minimap_enabled: false,
    cursor_blink: false,
    cursor_blink_interval_ms: 410,
    chat_auto_allow: true,
    agy_cli_auto_allow: true,
  }
  const colors = [
    'foreground',
    'background',
    'cursor',
    'selection_background',
    'selection_foreground',
    'chat_background',
  ]
  const fields = () =>
    js(
      `Array.from(document.querySelectorAll('.opt-fields input,.opt-fields select,.opt-fields button[name],.opt-fields textarea'), e=>e.name||e.getAttribute('aria-label')).sort()`,
    )
  const reopen = process.env.FLOWMUX_TEST_REOPEN
  async function checkAgy(tab, mode) {
    if (process.platform !== 'linux') return
    if (mode === 'pending') await change('agy_cli_auto_allow', false)
    const input = (data) =>
      js('window.flowmux.send(' + JSON.stringify({ op: 'input', id: tab, data }) + ')')
    const received = () => fs.readFileSync(path.join(profile, 'received'), 'utf8')
    const other = mode === 'other'
    const script = other ? 'codex.cjs' : 'agy.cjs'
    const agent = other ? '.agent-entry[title^="codex" i]' : '.agent-entry[title^="antigravity" i]'
    fs.copyFileSync(path.join(__dirname, 'agy.cjs'), path.join(profile, script))
    await input('node ' + script + (mode === 'pending' ? ' draft' : '') + '\r')
    await count(agent, 1)
    if (mode !== 'enabled') {
      await delay(700)
      assert.equal(received(), '', 'Manual permission prompt')
      if (mode === 'pending') await change('agy_cli_auto_allow', true)
    }
    if (mode === 'pending' || mode === 'enabled') {
      for (let i = 0; i < 500 && !received(); i++) await delay(10)
      const confirm = () => {
        for (const keys of ['1', '\r']) post({ terminal: { id: tab, keys, request: 'confirm' } })
      }
      if (mode === 'pending') {
        // The manual confirmation arrives just as agy restores the draft.
        await delay(60)
        confirm()
      }
      await delay(700)
      assert.equal(received(), '1', 'No duplicate approval or accidental draft submission')
      if (mode === 'pending') {
        confirm()
        for (let i = 0; i < 50 && received() !== '11\r'; i++) await delay(20)
        assert.equal(received(), '11\r', 'Normal typing resumes in the draft')
      } else {
        await input('r')
        for (let i = 0; i < 100 && received() !== '1r1'; i++) await delay(20)
        assert.equal(received(), '1r1', 'Same request after a brief return to the composer')
      }
    }
    await input('q')
    await count(agent, 0)
    console.log('agy CLI response verified', mode)
  }
  function checkIsolation(tab) {
    if (process.platform !== 'linux') return
    const proc = '/proc/' + state().pids[tab]
    const scope = fs.readFileSync(proc + '/cgroup', 'utf8').split('\n')
      .find(line => line.startsWith('0::/') && line.includes('-' + tab + '-'))
    // The host chooses isolation at startup and reads the limits per new shell.
    if (reopen) assert.equal(scope, undefined, 'Isolation disabled after restart')
    if (scope) {
      const dir = path.join('/sys/fs/cgroup', scope.slice(3))
      const limit = name => Number(fs.readFileSync(path.join(dir, name), 'utf8'))
      assert.equal(limit('memory.high'), 2 * 1024 ** 3)
      assert.equal(limit('memory.max'), 4 * 1024 ** 3)
      console.log('New terminal scope applied memory.high and memory.max')
    } else {
      assert.equal(Number(fs.readFileSync(proc + '/oom_score_adj', 'utf8')), values.child_oom_score_adj)
      console.log(reopen ? 'Reopened' : 'New', 'terminal applied the fallback OOM score')
    }
  }
  await click('Options')
  await count('.opt-General', 1)
  assert.deepEqual(
    await js("Array.from(document.querySelectorAll('.opt-nav button'), b=>b.innerText.trim())"),
    ['General', 'Theme', 'Keybindings', 'Update', 'Skills'],
  )
  if (!reopen) {
    // Include conditional fields and separate controls for the same setting.
    await count('input[name=agy_cli_auto_allow]:not(:checked)', 1)
    await count('.opacity-picker input:disabled', 2)
    await count('input[name=focus_border_color]:disabled', 1)
    if (windows) await set('shell_preset', 'custom')
    for (const [name, value] of Object.entries(values)) {
      if (name !== 'shell_preset') await set(name, value)
    }
    await count('.auto-agents input', 6)
    assert.deepEqual(
      await fields(),
      [
        ...Object.keys(values),
        ...(windows ? ['default_shell'] : []),
        'Focus border opacity',
        'font_family',
        'Search terminal fonts',
        'agent_idle_timeout_minutes',
        ...Array(6).fill('chat_auto_allow_agents'),
      ].sort(),
    )
    assert.deepEqual(
      await js(
        "Array.from(document.querySelectorAll('.opt-General button:not([name]):not([role=option])'),b=>b.innerText.trim())",
      ),
      ['Import GTK snapshot…', 'Open imported profile…'],
    )
    await count('[name=agent_idle_timeout_minutes]:disabled', 1)
    const slider = 'document.querySelector(".opacity-picker [type=range]")'
    await js(`{
      const el = ${slider}
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(el, '0')
      el.dispatchEvent(new Event('input', { bubbles: true }))
    }`)
    await wait("document.querySelector('[name=focus_border_opacity]').value === '0'")
    assert.equal(saved().focus_border_opacity, 60)
    await js(slider + ".dispatchEvent(new Event('change', {bubbles: true}))")
    await wait("document.documentElement.style.getPropertyValue('--pane-focus') === '#abcdef00'")
    assert.equal(saved().focus_border_opacity, 0)
    await set('focus_border_opacity', 60)
    await wait(slider + ".value === '60'")
    const { dialog } = require('electron')
    const open = dialog.showOpenDialog
    const picks = []
    try {
      fs.mkdirSync(path.join(profile, 'gtk-profiles'), { recursive: true })
      dialog.showOpenDialog = async (_, options) => {
        picks.push(options.properties)
        return { canceled: true }
      }
      for (const action of ['Import GTK snapshot…', 'Open imported profile…']) {
        await button(action)
        await wait("!document.querySelector('.opt-General button:disabled:not([name])')")
      }
      assert.deepEqual(picks, [['openFile'], ['openDirectory']])
    } finally {
      dialog.showOpenDialog = open
    }
    await js("document.querySelectorAll('.auto-agents input').forEach(e=>e.click())")
    await count('.auto-agents input:checked', 6)
    assert.equal(saved().chat_auto_allow_agents.length, 6)
    await set('chat_auto_allow', false)
    if (windows) await set('shell_preset', 'cmd')
    await wait('document.documentElement.dataset.minimap==="off"')
    await set('terminal_minimap_enabled', true)
  }
  const actual =
    await js(`Object.fromEntries(Array.from(document.querySelectorAll('.opt-General [name]'),
    e=>[e.name,e.type==='checkbox'?e.checked:e.value]))`)
  for (const [name, value] of Object.entries({
    ...values,
    terminal_minimap_enabled: true,
    chat_auto_allow: false,
  }))
    assert.equal(String(actual[name]), String(value), name)
  await button('Theme')
  await count('.opt-Theme', 1)
  assert.deepEqual(await fields(), [...colors, 'theme'].sort())
  if (!reopen) {
    const themes = await js(
      'Array.from(document.querySelectorAll("select[name=theme] option"),o=>o.value)',
    )
    for (const theme of themes) {
      await set('theme', theme)
      assert.equal(saved().theme ?? null, theme || null)
      await wait(`document.querySelector(".color-preview").style.backgroundColor ===
        getComputedStyle(document.querySelector(".xterm-screen").parentElement).backgroundColor`)
    }
    for (const [i, name] of colors.entries()) await set(name, '#ab120' + i)
    console.log('Applied', themes.length, 'theme choices')
  }
  for (const [i, name] of colors.entries()) {
    assert.equal(saved().theme_overrides[name], '#ab120' + i)
    assert.equal(await js(`document.querySelector('[name=${name}]').value`), '#ab120' + i)
  }
  await button('Close')
  await count('dialog', 0)
  assert.equal(win.webContents.getZoomFactor().toFixed(2), '1.08')
  await wait("document.querySelector('canvas.minimap')?.clientWidth===65")
  assert.equal(
    await js("getComputedStyle(document.querySelector('canvas.minimap')).opacity"),
    '0.78',
  )
  assert.deepEqual(
    await js(
      `['--pane-focus','--term-bg','--term-fg'].map(k=>document.documentElement.style.getPropertyValue(k))`,
    ),
    ['#abcdef99', '#ab1201', '#ab1200'],
  )
  console.log(
    reopen ? 'Reopened' : 'Applied',
    Object.keys(values).length,
    'General settings and six theme colors',
  )
  if (reopen) assert.equal(fs.existsSync(path.join(profile, 'history.json')), false)
  await checkLimit(id, 1500)
  if (!reopen) {
    await checkAgy(id, 'pending')
    await checkAgy(id, 'other')
    await click('Add tab')
    await count('.tab', 2)
    const other = await js("document.querySelector('.tab.is-active').dataset.surface")
    assert.notEqual(other, id)
    await checkLimit(other, 1500)
    checkIsolation(other)
    await checkAgy(other, 'enabled')
    await js('window.flowmux.send(' + JSON.stringify({ op: 'close', id: other }) + ')')
    await count('.tab', 1)
    return
  }
  checkIsolation(id)
  await checkAgy(id, 'enabled')
  if (!windows) {
    const shell = require('node:child_process').execFileSync(
      'ps',
      ['-p', String(state().pids[id]), '-o', 'comm='],
      { encoding: 'utf8' },
    )
    assert.match(shell.trim(), /(^|\/)-?(?:da)?sh$/)
  }
  const pane = state().spaces[0].focus
  const chat = await js(
    'window.flowmux.service(' +
      JSON.stringify({ op: 'openChat', agent: 'codex', pane, cwd: profile }) +
      ')',
  )
  await count('.conversation', 1)
  assert.deepEqual(
    await js(`(()=>{
    const s=getComputedStyle(document.querySelector('.conversation'))
    return [s.fontSize,s.lineHeight,s.backgroundColor]
  })()`),
    ['20px', '36px', 'rgb(171, 18, 5)'],
  )
  // A late shell title can clear a simulated terminal agent on Windows.
  post({ chat, name: 'Codex', approval: { key: 'fixture', title: 'Approval required', labels: ['Deny'] } })
  await count('.agents-bar', 1)
  await count('.agent-entry.attention', 1)
  for (const target of ['both', 'agent_bar', 'workspace', 'both']) {
    await change('agent_notification_target', target)
    await count('.ws-target.attention', target === 'agent_bar' ? 0 : 1)
    await count('.agent-entry.attention', target === 'workspace' ? 0 : 1)
  }
  post({ chat, approval: null })
  console.log('Unread agent highlighted in both lists and each list independently')
  const send = (m) =>
    js('window.flowmux.send(' + JSON.stringify({ op: 'surface', pane, ...m }) + ')')
  const file = path.join(profile, 'sample.txt')
  fs.writeFileSync(file, 'sample\n'.repeat(220))
  await send({ kind: 'editor', value: file })
  const map =
    'document.querySelector("iframe.editor")?.contentDocument?.querySelector(".monaco-editor .minimap")'
  await wait(
    '!!document.querySelector("iframe.editor")?.contentDocument?.querySelector(".view-lines")',
  )
  assert.ok(!(await js(map + '?.offsetWidth')))
  await change('editor_minimap_enabled', true)
  await wait(map + '?.offsetWidth>0')
  await change('editor_minimap_enabled', false)
  await wait('!' + map + '?.offsetWidth')
  const pages = []
  const server = require('node:http').createServer((req, res) => res.end('fixture'))
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  try {
    for (const kind of ['private', 'custom', 'chrome', 'firefox', 'webkit']) {
      if (kind === 'custom') await change('persist_browser_session', true)
      else if (kind !== 'private') await change('default_browser_engine', kind)
      const url = 'http://127.0.0.1:' + server.address().port + '/' + kind
      await send({ kind: 'browser', value: url })
      const view = () => win.contentView.children.find((v) => v.webContents?.getURL() === url)
      for (let i = 0; !view() && i < 150; i++) await delay(40)
      assert.ok(view(), kind)
      const page = view().webContents
      assert.equal(page.getZoomFactor().toFixed(2), '1.08')
      assert.equal(page.session.getStoragePath() === null, kind === 'private')
      pages.push(page)
    }
    assert.equal(new Set(pages.map((page) => page.session)).size, 5)
  } finally {
    server.close()
  }
  await click('Options')
  await button('Reset to defaults')
  await count('dialog', 0)
  await checkLimit(id, 5000)
  await checkAgy(id, 'reset')
  for (const page of pages) assert.equal(page.getZoomFactor().toFixed(2), '1.00')
  const reset = saved()
  for (const name of Object.keys(values))
    assert.equal(reset[name], name === 'agent_bar_mode' ? false : undefined, 'Reset ' + name)
  assert.equal(reset.default_shell, undefined)
  assert.equal(reset.chat_auto_allow_agents, undefined)
  assert.equal(Object.keys(reset.theme_overrides).length, colors.length)
  await click('Options')
  await button('Theme')
  for (const name of colors) {
    const clear = `document.querySelector('[name="${name}"]').closest('.key-row').querySelector('button')`
    await js(clear + '.click()')
    await wait(clear + '.disabled')
    assert.equal(saved().theme_overrides[name], undefined)
  }
  const custom = "document.querySelector('.opt-Theme [role=status]').innerText"
  assert.equal(await js(custom), 'Using theme colors')
  await set('foreground', '#123456')
  await wait(custom + "==='Custom colors active: 1. Kept when switching themes.'")
  await button('Reset theme colors')
  await wait("document.querySelectorAll('.opt-Theme .key-row button:enabled').length===0")
  assert.deepEqual(saved().theme_overrides, {})
  console.log('Chat typography, agent bar, Monaco minimap, browser profiles, zoom and reset passed')
}
