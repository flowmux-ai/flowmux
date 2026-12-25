// SPDX-License-Identifier: GPL-3.0-or-later
// Two Electron launches against one throwaway profile. Keep the real user session alone.
const assert = require('node:assert/strict')
const { spawn } = require('node:child_process')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async (win, paths, post, state) => {
  const js = (code) => win.webContents.executeJavaScript(code)
  async function wait(expression) {
    for (let i = 0; i < 260; i++) {
      if (await js(expression)) return
      await delay(55)
    }
    throw Error('Timeout ' + expression + ' ' + (await js('document.body.innerText.slice(0,400)')))
  }
  const command = (q) => js('window.flowmux.send(' + JSON.stringify(q) + ')')
  const click = (label) =>
    js(
      'Array.from(document.querySelectorAll("button")).find(b=>b.innerText.trim()===' +
        JSON.stringify(label) +
        ').click()',
    )
  const count = (selector, n) =>
    wait('document.querySelectorAll(' + JSON.stringify(selector) + ').length===' + n)
  const capture = async (name) => {
    if (!process.env.FLOWMUX_CAPTURE) return
    await win.webContents.capturePage(undefined, { stayHidden: true, stayAwake: true })
    win.webContents.invalidate()
    await delay(500)
    const png = await win.webContents.capturePage(undefined, { stayHidden: true, stayAwake: true })
    require('node:fs').writeFileSync(
      require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, name + '.png'),
      png.toPNG(),
    )
  }
  await count('.xterm', 1)
  const first = state().spaces[0].root.content.active
  const pid = state().pids[first]
  await delay(650)
  await command({
    op: 'input',
    id: first,
    data:
      process.platform === 'win32'
        ? "$global:keepValue='Flow'+'Background'; Write-Output $keepValue\r"
        : "keepValue=Flow'Background'; echo $keepValue\r",
  })
  await delay(700)
  const closeTab = () =>
    js(`document.querySelector('.tab.is-active [aria-label="Close tab"]').click()`)
  const checkClose = async (title) => {
    await count('dialog.alert', 1)
    assert.equal(await js("document.querySelector('dialog h2').innerText"), title)
    assert.equal(await js('document.activeElement.innerText'), 'Cancel')
    assert.doesNotMatch(
      await js("document.querySelector('dialog').innerText"),
      /Keep running|Terminate agent|Background|Agents|running process/,
    )
    await click('Cancel')
    await count('dialog', 0)
  }
  await closeTab()
  await checkClose('Close workspace?')
  win.close()
  await checkClose('Quit Flowmux?')
  // A title hint alone is not evidence of a live agent.
  post({ presence: first, name: 'Codex', status: 'working' })
  await closeTab()
  await checkClose('Close workspace?')
  post({ presence: first, name: 'Codex', process: true, status: 'idle' })
  await closeTab()
  await count('dialog .keep', 1)
  await js("document.querySelector('dialog .danger').focus()")
  post({ presence: first, process: true })
  await count('dialog .keep', 0)
  assert.equal(await js('document.activeElement.innerText'), 'Close')
  assert.doesNotMatch(await js("document.querySelector('dialog').innerText"), /agent|Keep running/i)
  await click('Cancel')
  await count('dialog', 0)
  post({ presence: first, name: 'Codex', process: true, status: 'idle' })
  await closeTab()
  await count('dialog .keep', 1)
  await capture('background-choice')
  await click('Keep running')
  await count('.agent-entry', 1)
  await count('.tab', 0)
  assert.equal(state().pids[first], pid)
  await js("document.querySelector('.agent-entry').click()")
  await count('.tab', 1)
  await count('.xterm', 1)
  assert.equal(state().pids[first], pid)
  const original = state().spaces[0]
  await command({ op: 'surface', kind: 'browser', pane: original.focus, value: 'about:blank' })
  await count('.tab', 2)
  await closeTab()
  await checkClose('Close tab?')
  await command({ op: 'activate', id: first })
  await count('.xterm', 1)
  await js(
    "document.querySelector('.workspace.active').dispatchEvent(new MouseEvent('contextmenu',{bubbles:true}))",
  )
  await count('dialog.menu', 1)
  await js(
    "Array.from(document.querySelectorAll('dialog [role=menuitem]')).find(b=>b.innerText.trim()==='Close workspace').click()",
  )
  await count('dialog .keep', 1)
  await click('Keep running')
  await count('.tab', 0)
  await count('.agent-entry', 1)
  await js("document.querySelector('.agent-entry').click()")
  await count('.tab', 2)
  assert.equal(state().spaces[0].id, original.id)
  assert.equal(state().spaces[0].focus, original.focus)
  assert.equal(state().pids[first], pid)
  const browser = state().spaces[0].root.content.surfaces.find((t) => t.kind.type === 'browser')
  await command({ op: 'close', id: browser.id })
  await count('.tab', 1)
  win.close()
  await count('dialog .keep', 1)
  await click('Keep running')
  await count('.xterm', 0)
  assert.equal(win.isVisible(), false)
  // Ask the same PowerShell/Bash to use its private variable while no renderer is mounted.
  await command({
    op: 'input',
    id: first,
    data:
      process.platform === 'win32'
        ? "Write-Output ($keepValue+'Resumed')\r"
        : 'echo ${keepValue}Resumed\r',
  })
  await delay(500)
  const second = spawn(process.execPath, ['.', '--integration-test'], {
    cwd: require('node:path').resolve(__dirname, '..'),
    windowsHide: true,
    env: { ...process.env, FLOWMUX_TEST_BACKGROUND: '', FLOWMUX_TEST_SECOND: '1' },
    stdio: 'ignore',
  })
  const exit = Promise.withResolvers()
  second.on('exit', (code) => exit.resolve(code))
  second.on('error', exit.reject)
  await count('.xterm', 1)
  assert.equal(await exit.promise, 0)
  assert.equal(paths.size, 1)
  assert.equal(state().pids[first], pid)
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'f',ctrlKey:true,altKey:true,shiftKey:true,bubbles:true}))",
  )
  await count('dialog.output input[type=text]', 1)
  await js(`{
    const field=document.querySelector('dialog.output input')
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,'FlowBackgroundResumed')
    field.dispatchEvent(new Event('input',{bubbles:true}))
  }`)
  await wait("document.querySelector('dialog.output').innerText.includes('FlowBackgroundResumed')")
  await capture('background-resume')
  await js("document.querySelector('dialog').dispatchEvent(new Event('cancel'))")
  await count('dialog', 0)
  const windows = process.platform === 'win32'
  if (windows || process.env.FLOWMUX_TEST_CLI) {
    const cli =
      process.env.FLOWMUX_TEST_CLI ||
      require('node:path').resolve(__dirname, '../bin/cli/flowmux.exe')
    const cmd = async (...args) =>
      JSON.parse(
        (
          await require('node:util').promisify(require('node:child_process').execFile)(
            cli,
            ['--json', ...args],
            {
              windowsHide: true,
              timeout: 12000,
              env: { ...process.env, FLOWMUX_SOCKET_PATH: process.env.FLOWMUX_DESKTOP_SOCKET },
            },
          )
        ).stdout,
      )
    const before = await cmd('tree')
    const workspace = before.tree.workspaces[0].id
    const { surface_created: created } = await cmd('new-tab', '--workspace', workspace)
    await count('.tab', 2)
    assert.equal(state().pids[first], pid)
    assert.equal(state().spaces[0].root.content.active, created.id)
    const { pane_split_done: split } = await cmd('split', 'pane:' + created.pane, '--right')
    await count('.xterm', 2)
    // A split from the CLI leaves the user's pane focused.
    assert.equal(state().spaces[0].focus, created.pane)
    assert.equal(state().pids[first], pid)
    await cmd('resize-pane', 'pane:' + split.new_pane, '--ratio', '0.62')
    await wait("document.querySelector('.split-first').style.flexBasis.startsWith('62')")
    await cmd('notify', '--pane', created.pane, '--title', 'CliNotice', 'Done')
    await cmd('notify-complete', '--agent', 'Claude', '--pane', created.pane)
    let listed
    for (let i = 0; i < 50 && listed?.notifications.entries.length !== 2; i++) {
      if (i) await delay(100)
      listed = await cmd('notifications', 'list')
    }
    const [notice, complete] = listed.notifications.entries
    // The inbox keeps the request's fields, as the GTK app lists them.
    assert.deepEqual(
      [notice.title, notice.body, notice.level, notice.pane, notice.surface],
      ['CliNotice', 'Done', 'info', created.pane, null],
    )
    assert.deepEqual([complete.title, complete.level], ['Claude ready', 'turn_completed'])
    assert.equal(listed.notifications.unread_count, 2)
    await js("document.querySelector('button[aria-label=Notifications]').click()")
    await count('.notice-icon[aria-label=Claude] img.emblem', 1)
    await count('.notice-icon[aria-label=Terminal] .icon-term', 1)
    await js("document.querySelector('dialog.notifications').dispatchEvent(new Event('cancel'))")
    await count('.notice-list', 0)
    assert.deepEqual(await cmd('notifications', 'mark-read', notice.id), {
      notification_state: { changed: true },
    })
    assert.equal((await cmd('notifications', 'list', '--unread')).notifications.entries.length, 1)
    // Opening a read notification still shows its tab, which acknowledges
    // every notification that tab raised.
    assert.deepEqual(await cmd('notifications', 'open', notice.id), {
      notification_state: { changed: true },
    })
    for (let i = 0; i < 50; i++) {
      if (!(await cmd('notifications', 'list', '--unread')).notifications.entries.length) break
      await delay(100)
    }
    const unread = await cmd('notifications', 'list', '--unread')
    assert.equal(unread.notifications.entries.length, 0)
    assert.deepEqual(await cmd('notifications', 'jump-to-unread'), {
      notification_state: { changed: false },
    })
    await cmd('focus-pane', split.new_pane)
    await assert.rejects(
      cmd('notifications', 'open', require('node:crypto').randomUUID()),
      /No such notification/,
    )
    await cmd('notifications', 'clear')
    assert.equal((await cmd('notifications', 'list')).notifications.entries.length, 0)
    if (windows)
      await assert.rejects(cmd('read-screen', split.new_pane), /Run inside a Flowmux terminal/)
    const target = 'pane:' + split.new_pane
    const run = windows ? '& ' + quote(cli) : quote(cli)
    const result = require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'screen-text.txt')
    function quote(text) {
      return "'" + (windows ? text.replaceAll("'", "''") : text.replaceAll("'", "'\\''")) + "'"
    }
    const text = windows ? "Write-Output ('CliScreen'+'Verified')" : "echo CliScreen'Verified'"
    const output = windows ? ' | Out-File -Encoding utf8 ' + quote(result) : ' > ' + quote(result)
    const data =
      [
        run + ' send-keys ' + target + ' ' + quote(text),
        run + ' send-key Enter --pane ' + target,
        windows ? 'Start-Sleep -Milliseconds 800' : 'sleep .8',
        run + ' read-screen ' + target + output,
      ].join('; ') + '\r'
    await delay(700)
    await command({ op: 'input', id: created.id, data })
    const fs = require('node:fs')
    for (let i = 0; i < 200; i++) {
      if (fs.existsSync(result) && fs.statSync(result).size) break
      await delay(60)
    }
    const plain = fs.readFileSync(result, 'utf8')
    assert.match(plain, /CliScreenVerified/)
    assert.ok(!plain.includes('\x1b'))
    if (!windows)
      assert.match((await cmd('capture-pane', target)).screen_contents.text, /CliScreenVerified/)
    assert.equal(state().pids[first], pid)
    await capture('cli-screen')
    console.log(
      'CLI refocused the existing session, split and resized a pane, sent Enter and read the live screen',
    )
  }
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'p',ctrlKey:flowmux.platform!=='darwin',metaKey:flowmux.platform==='darwin',shiftKey:true,bubbles:true}))",
  )
  await count('dialog.palette', 1)
  await click('Workspace template: Agent + tests + browser')
  await count('dialog.alert', 1)
  await wait("document.activeElement.innerText==='Create'")
  await capture('template-confirm')
  await click('Create')
  await count('.workspace', 2)
  await count('.xterm', 2)
  await count('.web-pane', 1)
  await count('.pane', 3)
  await wait(
    "document.querySelector('.workspace.active').innerText.includes('Agent + tests + browser')",
  )
  assert.equal(state().pids[first], pid)
  await delay(800)
  await capture('template')
  console.log(
    'Kept PID ' + pid + ' across tab detachment, background output and a separate app launch',
  )
}
