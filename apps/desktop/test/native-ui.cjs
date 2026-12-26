// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const fs = require('node:fs'),
  path = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async ({ state: layout, post, js, wait, count, context, capture, click, connection }) => {
  const win = process.platform === 'win32'
  const exec = require('node:util').promisify(require('node:child_process').execFile)
  const provider = process.env.FLOWMUX_TEST_NATIVE
  const parent = provider === 'opencode' ? 'ses_parent' : '31fb54ca-ac7c-43eb-a449-1cf605d73528',
    child = provider === 'opencode' ? 'ses_child' : '2a2b0266-c3c6-42c7-9c81-fb56b83d92df'
  const root = process.env.FLOWMUX_DESKTOP_CWD
  const file = (name) => path.join(root, name)
  const signal = (name) => fs.writeFileSync(file(name), '')
  const screen = () => js("document.querySelector('.screen')?.innerText.slice(-600)")
  async function ready(name) {
    for (let i = 0; i < 180; i++) {
      if (fs.existsSync(file(name))) return
      await delay(60)
    }
    throw Error(name + ' did not arrive: ' + (await screen()))
  }
  const source = await js("document.querySelector('.tab.is-active').dataset.surface")
  const send = (m) => js('window.flowmux.send(' + JSON.stringify(m) + ')')
  const menu =
    "Array.from(document.querySelectorAll('dialog button')).find(b=>b.innerText==='Fork session')"
  const cancel = () => js("document.querySelector('dialog').dispatchEvent(new Event('cancel'))")
  await delay(750)
  const mode = process.env.FLOWMUX_TEST_HANDOFF
  if (mode === 'stopped') {
    const old = JSON.parse(fs.readFileSync(file('stopped'), 'utf8'))
    assert.equal(source, old.id)
    assert.notEqual(layout().pids[source], old.pid)
    assert.equal(layout().spaces[0].root.content.surfaces[0].kind.cwd, old.cwd)
    await count('.agent-state', 0)
    assert.ok(!fs.existsSync(file('resumed')))
    assert.ok(!fs.existsSync(path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'terminal-agents.json')))
    console.log('Stop agents kept the terminal and directory without resuming the CLI')
    return
  }
  if (mode === 'restore' || mode === 'disabled') {
    const id = process.env.FLOWMUX_TEST_SAVED_SURFACE
    const original = fs.readFileSync(file('source'), 'utf8')
    await count('.tab', 2)
    const select = async (tab) => {
      await send({ op: 'activate', id: tab })
      await wait(
        "document.querySelector('.focused .tab.is-active')?.dataset.surface===" +
          JSON.stringify(tab),
      )
    }
    const pane = await js(
      `document.querySelector('.tab[data-surface="${id}"]').closest('[data-pane]').dataset.pane`,
    )
    const endpoint = win
      ? connection.control.replace('pipe\\flowmux-', 'pipe\\flowmux-origin-')
      : path.join(path.dirname(connection.control), 'origin')
    const read = async () => {
      const result = await exec(
        file('flowmuxctl' + (win ? '.exe' : '')),
        ['--json', 'read-screen', pane],
        {
          env: {
            ...process.env,
            FLOWMUX_SOCKET_PATH: endpoint,
            FLOWMUX_CLI_TOKEN: connection.token,
          },
          windowsHide: true,
          timeout: 10000,
        },
      )
      return JSON.parse(result.stdout).screen_contents.text
    }
    await select(original)
    await js(
      "document.dispatchEvent(new KeyboardEvent('keydown',{key:'f',ctrlKey:true,altKey:true,shiftKey:true,bubbles:true}))",
    )
    await wait("!!document.querySelector('dialog.output input')")
    await js(`{
      const field=document.querySelector('dialog.output input')
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,'Previous')
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    await wait("document.querySelector('.output-list').innerText.includes('PreviousShellHistory')")
    assert.equal(
      await js("document.querySelector('.output-list').innerText.includes('PreviousAgentHistory')"),
      mode === 'disabled',
    )
    await cancel()
    await count('dialog', 0)
    await select(id)
    if (mode === 'disabled') {
      await delay(650)
      assert.doesNotMatch(await read(), /hook fixture/)
      await count('.agent-state', 0)
      await click('Options')
      await wait(
        "document.querySelector('input[name=auto_resume_agent_sessions]')?.checked===false",
      )
      await cancel()
      await count('dialog', 0)
      // The open graph and its height survive a full host and renderer restart.
      await wait(
        "document.querySelector('.flow-strip')?.clientHeight===Number(" +
          JSON.stringify(fs.readFileSync(file('flow-height'), 'utf8')) +
          ')',
      )
      // Only open sessions bring their family in; closed ones in the folder do not.
      await wait("document.querySelector('.flow-canvas').ariaBusy==='false'")
      await count('.flow-strip [data-key]', 0)
      await capture('native-' + provider + '-closed')
      assert.ok(!fs.existsSync(file('resumed')))
      const pane = await js("document.querySelector('.pane.focused').dataset.pane")
      await js(`window.flowmux.service({op:'sessionFlow',panel:'test',action:'list'})`)
      await js(`window.flowmux.service({op:'sessionFlow',panel:'test',action:'resume',pane:${JSON.stringify(pane)},provider:'${provider}',sessionId:'${child}'})`)
      await ready('resumed')
      const [surface, flag, session] = fs.readFileSync(file('resumed'), 'utf8').split(' ')
      assert.notEqual(surface, id)
      assert.equal(flag, { codex: 'resume', claude: '--resume', opencode: '--session' }[provider])
      assert.equal(session, child)
      await count('.pane', 3)
      await count('.flow-strip [data-live=true]', 1)
      await count('.flow-strip line', 1)
      await wait(`document.querySelector('.flow-strip [data-id="${child}"]')?.dataset.key==='${provider}:${child}'`)
      signal('finish-resume')
      await ready('resume-finished')
      console.log(
        provider,
        'closed fork restored from trusted hooks, unrelated history excluded and manual resume verified',
      )
      return
    }
    await ready('resumed')
    assert.equal(
      fs.readFileSync(file('resumed'), 'utf8'),
      id +
        ' ' +
        { codex: 'resume ', claude: '--resume ', opencode: '--session ' }[provider] +
        child,
    )
    const live = await read()
    assert.doesNotMatch(live, /PreviousAgentHistory/)
    assert(live.replace(/\s+/g,'').includes(child))
    await capture('native-' + provider + '-restore')
    signal('finish-resume')
    await ready('resume-finished')
    await delay(650)
    await send({
      op: 'input',
      id,
      data: win ? "Write-Host ('Shell'+'Returned')\r" : "echo Shell'Returned'\r",
    })
    await delay(750)
    assert.match(await read(), /ShellReturned/)
    await count('.tab', 2)
    console.log(
      provider,
      'original surface, matching session ID, selective history and shell after exit passed',
    )
    return
  }
  // Check command resolution before asking PowerShell to invoke the stub.
  const cmd = win
    ? 'if ((Get-Command ' +
      provider +
      ").Source -eq (Join-Path $pwd '" +
      provider +
      ".exe')) { & " +
      provider +
      ' --fixture }'
    : './' + provider + ' --fixture'
  const state = (status) =>
    wait("!!document.querySelector('.agent-state[data-state=" + status + "]')")
  const inspect = async (...extra) =>
    JSON.parse(
      (
        await exec(file('flowmuxctl' + (win ? '.exe' : '')), ['--json', 'agents', ...extra], {
          env: {
            ...process.env,
            FLOWMUX_SOCKET_PATH: win
              ? connection.control.replace('pipe\\flowmux-', 'pipe\\flowmux-origin-')
              : path.join(path.dirname(connection.control), 'origin'),
            FLOWMUX_CLI_TOKEN: connection.token,
          },
          windowsHide: true,
          timeout: 10000,
        })
      ).stdout,
    )
  if (!mode && provider === 'codex') {
    await send({ op: 'input', id: source, data: cmd.replace('--fixture', '--screen-only') + '\r' })
    for (const step of ['idle', 'working', 'blocked', 'resumed', 'done']) {
      const status = step === 'resumed' ? 'working' : step
      await state(status)
      if (step === 'working')
        await wait("document.querySelector('.agent-desc')?.innerText.includes('Checking files')")
      const [row] = await inspect('--explain', '--surface', source)
      assert.equal(row.status, status)
      assert.equal(row.status_source, 'screen')
      assert.equal(row.identity_source, 'process')
      signal(step)
    }
    await delay(650)
    await click('Notifications')
    await count('.notice-list .notice-open', 2)
    assert.deepEqual(
      await js("Array.from(document.querySelectorAll('.notice-list b'), b => b.innerText)"),
      ['Completed', 'Input request'],
    )
    await count('.notice-icon[aria-label=Codex] .blossom', 2)
    assert.equal(await js("document.querySelector('.notice-body').innerText"), 'Checking files')
    await cancel()
    signal('repeat')
    await count('.agent-entry', 0)
    signal('check-progress')
    console.log('Without hooks, the live grid, CLI and two unique inbox events agree')
  }
  await send({ op: 'input', id: source, data: cmd + '\r' })
  if (!mode) await click('Agents bar')
  const description = "document.querySelector('.agents-bar .agent-desc')?.innerText"
  if (!mode && provider === 'codex') {
    await wait(description + ".includes('Reviewing changes')")
    signal('run-tool')
    await wait(description + ".includes('Using shell')")
    signal('start-child')
  }
  await ready('waiting')
  const waiting = provider === 'codex' ? 'working' : 'blocked'
  await state(waiting)
  if (mode === 'stop') {
    fs.writeFileSync(file('stopped'), JSON.stringify({
      id: source, pid: layout().pids[source], cwd: layout().spaces[0].root.content.surfaces[0].kind.cwd,
    }))
    post({ confirmQuit: true })
    await wait("document.querySelector('dialog .danger')?.innerText==='Stop agents'")
    await count('dialog .keep', 1)
    return { quit: () => js("document.querySelector('dialog .danger').click()") }
  }
  await send({ op: 'titleSignal', id: source, title: 'Gemini • Done' })
  await delay(3400)
  await state(waiting)
  if (!mode) {
    const detail = provider === 'codex' ? 'Running subagents' : 'Waiting for approval'
    await wait(description + `.includes('${detail}')`)
    assert.doesNotMatch(await js("document.querySelector('.agent-desc').innerText"), /Checked files/)
  }
  const [evidence] = await inspect('--explain', '--surface', source)
  assert.equal(evidence.status, waiting)
  if (provider === 'codex') {
    assert.equal(evidence.children.parent_completion_pending, true)
    assert.deepEqual(evidence.children.active, [
      { id: 'worker', turn_id: 'child', pending_waits: [] },
    ])
  } else {
    assert.equal(evidence.pending_waits.length, 1)
    assert.equal(evidence.pending_waits[0].scope, provider === 'opencode' ? 'tool' : 'permission')
  }
  await context('.screen')
  await wait(menu + '?.disabled===true')
  await capture('native-' + provider + '-wait')
  await cancel()
  await count('dialog', 0)
  signal('settle')
  await ready('parent-ready')
  await state('done')
  if (!mode) {
    await wait(description + ".includes('Checked files')")
    await click('Agents bar')
  }
  await click('Notifications')
  await wait("document.querySelector('.notice-list b')?.innerText==='Completed'")
  const icon = provider === 'codex' ? '.blossom' : 'img.emblem'
  await wait("!!document.querySelector('.notice-open .notice-icon " + icon + "')")
  if (!mode) assert.equal(await js("document.querySelector('.notice-body').innerText"), 'Checked files')
  await cancel()
  await count('dialog', 0)
  // The original CLI lists the hook-verified agent from the desktop tree.
  const agents = await inspect()
  assert.deepEqual(agents.find((a) => a.tab === source)?.pending_waits, [])
  const row = agents.find((a) => a.tab === source)
  assert.equal(row?.agent, provider)
  assert.equal(row.status, 'done')
  assert.equal(row.identity_source, 'hook')
  // The turn is done but the same provider process is still attached.
  await click('Close tab')
  await count('dialog .keep', 1)
  await cancel()
  await count('dialog', 0)
  await context('.screen')
  await wait(menu + '?.disabled===false')
  await capture('native-' + provider + '-menu')
  await js(menu + '.click()')
  await count('.tab', 2)
  await ready('child-ready')
  await count('.pane', 2)
  assert.ok(
    await js(
      "document.querySelectorAll('.pane')[1].getBoundingClientRect().left>document.querySelectorAll('.pane')[0].getBoundingClientRect().left",
    ),
  )
  assert.equal(
    fs.readFileSync(file('child-ready'), 'utf8'),
    {
      codex: 'fork ' + parent,
      claude: '--resume ' + parent + ' --fork-session',
      opencode: '--session ' + parent + ' --fork',
    }[provider],
  )
  await click('Session Flow')
  await count('.flow-strip button[data-live=true]', 2)
  await count('.flow-strip line', 1)
  if (mode === 'save') {
    const height = "document.querySelector('.flow-strip').clientHeight"
    const before = await js(height)
    await js(
      "document.querySelector('.flow-resize').dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true}))",
    )
    await wait(height + '===' + (before + 12))
    fs.writeFileSync(file('flow-height'), String(before + 12))
  }
  await wait(
    "document.querySelector('.flow-strip [aria-current=true]')?.dataset.id===" +
      JSON.stringify(child),
  )
  await capture('native-' + provider + '-flow')
  await js('document.querySelector(\'.flow-strip [data-id="' + parent + '"]\').click()')
  await wait(
    "document.querySelector('.focused .tab.is-active').dataset.surface===" + JSON.stringify(source),
  )
  await context('.screen')
  await wait(menu + '?.disabled===false')
  signal('end-parent')
  await ready('ended')
  // As in GTK, an ended parent without a saved history stays as a placeholder.
  await count(`.flow-strip [data-id="${parent}"][data-star=missing]`, 1)
  await count('.flow-strip line', 1)
  await js(menu + '.click()')
  await delay(550)
  await count('.tab', 2)
  if (mode === 'save') {
    fs.writeFileSync(file('source'), source)
    // Simulate losing the retained process after an explicit Keep running.
    await send({ op: 'keepRunning' })
    const checkpoint = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'terminal-agents.json')
    for (let i = 0; i < 100 && !fs.existsSync(checkpoint); i++) await delay(50)
    assert.ok(fs.existsSync(checkpoint))
  } else signal('exit')
  console.log(
    provider,
    'active-turn guard, native fork, parent focus and stale context action passed',
  )
}
