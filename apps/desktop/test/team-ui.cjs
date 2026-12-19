// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const exec = require('node:util').promisify(require('node:child_process').execFile)
module.exports = async ({ js, wait, click, count, connection, state, capture }) => {
  if (process.platform === 'darwin' && process.env.FLOWMUX_TEST_VISIBLE !== '1')
    assert.equal(require('electron').app.dock.isVisible(), false, 'Hidden test appeared in the Dock')
  const agent = process.env.FLOWMUX_TEST_NATIVE
  const file = (name) => path.join(process.env.FLOWMUX_DESKTOP_CWD, name)
  const input = "document.querySelector('.compose textarea')"
  const send = (m) => js('window.flowmux.send(' + JSON.stringify(m) + ')')
  const draft = async (value) => {
    await js(
      '{const f=' +
        input +
        ';Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,"value").set.call(f,' +
        JSON.stringify(value) +
        ');f.dispatchEvent(new Event("input",{bubbles:true}))}',
    )
    await wait(input + '.value===' + JSON.stringify(value))
  }
  const profile = process.env.FLOWMUX_DESKTOP_PROFILE
  const journal = path.join(profile, 'team-queue.json')
  if (process.env.FLOWMUX_TEST_HANDOFF === 'review') {
    await count('[data-task=recovered]', 1)
    await count('[data-task=unconfirmed]', 1)
    await count('[data-task=running]', 0)
    await wait(input + ".value.endsWith(' stale')")
    await draft('')
    await js("document.querySelector('[data-task=recovered] button:not(:disabled)').click()")
    await wait(input + ".value.endsWith(' second')")
    await click('Dismiss task')
    await count('[data-task=recovered]', 0)
    await click('Dismiss task')
    await count('[data-task=unconfirmed]', 0)
    assert.deepEqual(JSON.parse(fs.readFileSync(journal)), [])
    console.log('Cold host restart kept queued and uncertain work separate without submitting')
    return
  }
  const windows = process.platform === 'win32'
  const env = {
    ...process.env,
    FLOWMUX_SOCKET_PATH: windows
      ? connection.control.replace('pipe\\flowmux-', 'pipe\\flowmux-origin-')
      : path.join(path.dirname(connection.control), 'origin'),
  }
  if (windows) env.FLOWMUX_CLI_TOKEN = connection.token
  const cli = file(windows ? 'flowmuxctl.exe' : 'flowmuxctl')
  const run = async (...args) =>
    JSON.parse(
      (
        await exec(
          (!windows && args[0] === 'team-spawn' && process.env.FLOWMUX_TEST_CLI) || cli,
          [...args, '--json'],
          {
            env,
            windowsHide: true,
            timeout: 10000,
            cwd: process.env.FLOWMUX_DESKTOP_CWD,
          },
        )
      ).stdout,
    )
  const spawn = async (pane, shell, role, cwd = '.') =>
    (await run('team-spawn', pane, '--cwd', cwd, '--role', role, '--shell', shell)).surface_created
  const original = state().spaces[0]
  await assert.rejects(spawn(original.focus, agent, 'not allowed'), /Team workspace/)
  const team = (await run('workspace', 'new', '--team', '--background')).workspace_created.id
  await count('.workspace', 2)
  await count('.workspace:not(.active) .ws-team + strong', 1)
  await count('.workspace.active .ws-team', 0)
  const pane = state().spaces.find((w) => w.id === team).focus
  if (windows && agent === 'codex') {
    const helper = path.resolve('../../.agents/skills/flowmux-team/scripts/team.py')
    const python = process.env.FLOWMUX_TEST_PYTHON || 'python.exe'
    const probe = async (workspace, ...flags) => {
      const surface = workspace.panes[0].tabs[0].id
      const child = {
        ...env,
        FLOWMUX_BUNDLED_CLI_PATH: cli,
        FLOWMUX_SURFACE_ID: surface,
        FLOWMUX_PANE_ID: workspace.panes[0].id,
      }
      for (const key of ['CODEX_THREAD_ID', 'CODEX_SESSION_ID', 'CLAUDECODE', 'CLAUDE_CODE_ENTRYPOINT', 'FLOWMUX_AGENT_NAME'])
        delete child[key]
      const opts = { env: child, windowsHide: true, timeout: 15000 }
      const identity = JSON.parse((await exec(cli, ['--json', 'identify'], opts)).stdout)
      assert.equal(identity.surface, surface)
      assert.equal(identity.workspace, workspace.id)
      const result = await exec(python, [helper, 'context', ...flags], opts)
      return JSON.parse(result.stdout).mode
    }
    const workspaces = (await run('tree')).tree.workspaces
    const work = workspaces.find((w) => w.id === team)
    assert.equal(await probe(workspaces.find((w) => w.id === original.id)), 'inline')
    assert.equal(await probe(work), 'team')
    await assert.rejects(probe(work, '--socket', 'other'), /differs from the originating window/)
    console.log('Windows identify and team.py resolved both inline and Team contexts')
  }
  await assert.rejects(spawn(pane, 'missing-flowmux-worker', 'Review'), /not executable/)
  await assert.rejects(spawn(pane, agent, ' '), /role/)
  await assert.rejects(spawn(pane, agent, 'Review', 'missing-directory'), /local folder/)
  const workspace = async () => (await run('tree')).tree.workspaces.find((w) => w.id === team)
  assert.equal((await workspace()).panes.length, 1)
  if (!windows) {
    // The GTK team helper passes a generated executable launcher, not a shell command line.
    const launcher = file('worker launcher.sh')
    fs.writeFileSync(
      launcher,
      '#!/bin/sh\nprintf "%s" "$FLOWMUX_PANE_ID" > worker-pane\nwhile [ ! -e done-launcher ]; do sleep 0.05; done\n',
      { mode: 0o700 },
    )
    const child = await spawn(pane, launcher, 'Script worker')
    for (let i = 0; i < 100 && !fs.existsSync(file('worker-pane')); i++)
      await new Promise((resolve) => setTimeout(resolve, 30))
    assert.equal(fs.readFileSync(file('worker-pane'), 'utf8'), child.pane)
    fs.writeFileSync(file('done-launcher'), '')
    for (let i = 0; i < 100 && (await workspace()).panes.length !== 1; i++)
      await new Promise((resolve) => setTimeout(resolve, 30))
    assert.equal((await workspace()).panes.length, 1)
  }
  async function launch(agent, n) {
    if (n === 3) {
      await click('Maximize pane')
      await count('.zoom-badge', 1)
    }
    const role = '검토 · ' + agent
    const worker = await spawn(pane, n === 2 ? agent : file(agent + (windows ? '.exe' : '')), role)
    const row = (await workspace()).panes.find((p) => p.id === worker.pane)
    assert.notEqual(worker.pane, pane)
    assert.equal(row.tabs.length, 1)
    // A worker's hooks may already have bound it when the tree is read.
    const [{ agent: bound, ...tab }] = row.tabs
    assert.deepEqual(tab, { id: worker.id, title: role, kind: 'terminal', active: true })
    if (bound) assert.equal(bound.name, agent)
    if (n === 2) {
      assert.equal(state().current, original.id)
      await count('.pane', 1)
      await send({ op: 'select', workspace: team })
    } else {
      await count('.zoom-badge', 1)
      assert.equal(
        await js("document.querySelector('.zoom-badge').closest('.pane').dataset.pane"),
        pane,
      )
      await click('Restore pane')
    }
    await count('.pane', n)
    await count('.tab', n)
    assert.equal(await js("document.querySelector('.pane.focused').dataset.pane"), pane)
    await count('.agent-entry .agent-state[data-state=done]', n - 1)
    await wait("document.activeElement.closest('.pane')?.dataset.pane===" + JSON.stringify(pane))
    return worker.id
  }
  const terminal = await launch(agent, 2)
  await count('.workspace.active .ws-team + strong', 1)
  await click('Pane actions')
  await count('dialog.menu', 1)
  assert.deepEqual(
    await js(
      "Array.from(document.querySelectorAll('dialog.menu [role=menuitem]'),el=>el.innerText.trim())",
    ),
    ['Code Review', 'Close Pane'],
  )
  await capture('team-menu')
  await js("document.querySelector('dialog.menu').dispatchEvent(new Event('cancel'))")
  await count('dialog.menu', 0)
  const other = agent === 'codex' ? 'claude' : 'codex'
  const parallel = '@' + other + '-' + (await launch(other, 3)).slice(0, 8)
  console.log('Team spawn checked workspace, shell, role, split, focus and background launch')
  await capture('team-splits')
  await send({ op: 'surface', pane, kind: 'chat', value: 'codex' })
  await wait('!!' + input)
  assert.equal(await js('getComputedStyle(' + input + ').fontSize'), '16px')
  assert.equal(await js("getComputedStyle(document.querySelector('.transcript')).fontSize"), '16px')
  const address = '@' + agent + '-' + terminal.slice(0, 8)
  const assign = async (body) => {
    await draft(address + ' ' + body)
    await click('Send')
    await wait(input + ".value===''")
  }
  const jobs = async (state, n = 1) => {
    try {
      await count('[data-task="' + state + '"]', n)
    } catch (e) {
      console.error('Terminal tasks', await js("document.querySelector('.team-jobs')?.innerText"))
      console.error('Fixture files', fs.readdirSync(process.env.FLOWMUX_DESKTOP_CWD))
      throw e
    }
  }
  await draft(address)
  await wait("document.querySelector('.mention-menu')?.innerText.includes('Terminal')")
  await assign('first\n' + parallel + ' independent')
  await jobs('running')
  await assign('second')
  await jobs('queued')
  await assign('cancel me')
  await jobs('queued', 2)
  await click('Cancel queued task')
  await jobs('cancelled')
  // Both providers stay attached. Only the primary fixture waits for input.
  const hold = async (state) => {
    if (!fs.existsSync(file('soak'))) return
    const duration = Number(fs.readFileSync(file('soak'), 'utf8')) * 500
    const start = performance.now()
    do {
      const left = duration - (performance.now() - start)
      await new Promise((resolve) => setTimeout(resolve, Math.min(60000, left)))
      await jobs(state)
      await jobs('queued')
      assert.ok(!fs.existsSync(file('received-2')))
      assert.deepEqual(
        JSON.parse(fs.readFileSync(journal)).map((j) => j.state),
        [state, 'queued'],
      )
      console.log(agent, state, Math.round((performance.now() - start) / 1000), 's, queue intact')
    } while (performance.now() - start < duration)
  }
  await jobs('finished')
  await hold('running')
  fs.writeFileSync(file('block'), '')
  await jobs('waiting')
  await jobs('finished')
  const explained = await run('agents', '--explain', '--surface', terminal)
  assert.equal(explained.length, 1)
  assert.equal(explained[0].status, 'blocked')
  const summary = (await run('agents')).find((a) => a.tab === terminal)
  assert.deepEqual(summary.pending_waits, explained[0].pending_waits)
  assert.equal(summary.attention, explained[0].attention)
  const [pending] = explained[0].pending_waits
  assert.equal(pending.scope, 'permission')
  assert.equal(pending.reason, 'approval')
  assert.equal(pending.count, 1)
  assert.ok(Number.isFinite(Date.parse(pending.since)))
  // Browser input must stay separate from the terminal's permission request.
  if (agent === 'codex' && process.env.FLOWMUX_TEST_CLI) {
    const server = require('node:http').createServer((_req, res) => {
      res.setHeader('Content-Type', 'text/html')
      res.end('<button onclick="if(event.isTrusted)this.textContent=\'Saved\'">Save</button>')
    })
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
    const browser = async (...args) =>
      (
        await exec(process.env.FLOWMUX_TEST_CLI, ['browser', ...args], { env, timeout: 10000 })
      ).stdout.trim()
    try {
      const url = 'http://127.0.0.1:' + server.address().port
      const opened = JSON.parse(await browser('open', url, '--pane', pane, '--json'))
      const target = opened.browser_pane_opened.pane
      assert.equal(await browser('wait', target, '--text', 'Save'), 'true')
      const snapshot = JSON.parse(await browser('snapshot', target, '--interactive'))
      const [button] = Object.keys(snapshot.refs)
      await browser('click', target, button)
      assert.equal(await browser('wait', target, '--text', 'Saved'), 'true')
      await jobs('waiting')
      await jobs('queued')
      assert.ok(!fs.existsSync(file('received-2')))
      assert.deepEqual(
        (await run('agents', '--explain', '--surface', terminal))[0].pending_waits,
        explained[0].pending_waits,
      )
      await send({ op: 'close', id: snapshot.page.surface_id })
      await count('.web-pane', 0)
      await js(input + '.focus()')
      await wait("document.querySelector('.focused')?.dataset.pane===" + JSON.stringify(pane))
      console.log('Trusted browser click preserved agent permission, queued task and chat focus')
    } finally {
      server.closeAllConnections()
      server.close()
    }
  }
  await hold('waiting')
  const saved = JSON.parse(fs.readFileSync(journal))
  assert.deepEqual(
    saved.map((j) => j.state),
    ['waiting', 'queued'],
  )
  fs.copyFileSync(journal, file('saved-queue'))
  const independent = fs.readFileSync(file('parallel'), 'utf8')
  assert.ok(independent.includes(parallel + ' independent') && !independent.includes('first'))
  const blocked = parallel + ' do not send\n' + address + ' never approve'
  await draft(blocked)
  await click('Send')
  await wait(
    "document.querySelector('.conversation [role=alert]')?.innerText.includes('ready agent')",
  )
  assert.equal(await js(input + '.value'), blocked)
  await jobs('finished')
  assert.ok(!fs.existsSync(file('received-2')))
  assert.equal(await js("document.querySelectorAll('[data-task]').length"), 4)
  const chat = await js("document.querySelector('.focused .tab.is-active').dataset.surface")
  await js("document.querySelector('[data-task=waiting] button').click()")
  const active = "document.querySelector('.focused .tab.is-active')?.dataset.surface==="
  await wait(active + JSON.stringify(terminal))
  await send({ op: 'input', id: terminal, data: '\r' })
  await send({ op: 'activate', id: chat })
  await wait(active + JSON.stringify(chat))
  await jobs('finished', 3)
  for (const [index, word] of ['first', 'second'].entries()) {
    const data = fs.readFileSync(file('received-' + (index + 1)), 'utf8')
    assert.ok(data.includes(address + ' ' + word), data)
    assert.ok(!data.includes('cancel me') && !data.includes('independent'))
  }
  await assign('exit')
  await jobs('unconfirmed')
  await count('.tab', 3)
  fs.writeFileSync(file('finish-parallel'), '')
  await count('.tab', 2)
  await draft(address + ' stale')
  await click('Send')
  await wait(
    "document.querySelector('.conversation [role=alert]')?.innerText.includes('Check the recipient')",
  )
  await count('.question', 0)
  console.log(agent, 'Team terminal fan-out, FIFO, cancellation, permission wait and exit passed')
}
