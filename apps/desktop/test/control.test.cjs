// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { randomUUID } = require('node:crypto')
const { promisify } = require('node:util')
const { execFile } = require('node:child_process')
const { control, answer } = require('../control.cjs')
const cli =
  process.env.FLOWMUX_TEST_CLI ||
  (process.platform === 'win32'
    ? require('node:path').resolve(__dirname, '../bin/cli/flowmux.exe')
    : null)
const id = randomUUID(),
  pane = randomUUID(),
  tab = randomUUID()
const layout = {
  current: id,
  spaces: [
    {
      id,
      name: 'Flowmux',
      root: {
        kind: 'leaf',
        id: pane,
        content: {
          active: tab,
          surfaces: [{ id: tab, title: 'Shell', kind: { type: 'terminal', cwd: process.cwd() } }],
        },
      },
    },
  ],
}
test('IPC resolves only live targets', () => {
  const sent = []
  const send = (q) => sent.push(q)
  assert.ok(answer({ verb: 'surface_focus', surface: tab, pane: randomUUID() }, layout, send).error)
  assert.equal(answer({ verb: 'surface_focus', surface: tab, pane }, layout, send), 'ok')
  assert.deepEqual(sent, [{ op: 'selectTab', pane, id: tab }])
})
test('Existing Flowmux CLI reads preview IPC', { skip: !cli }, async (t) => {
  const ctl = control(
    () => layout,
    () => {},
    () => {},
  )
  t.after(() => ctl.close())
  for (const args of [['ping'], ['tree'], ['workspace', 'ls'], ['workspace', 'current']]) {
    const { stdout } = await promisify(execFile)(cli, args, {
      env: { ...process.env, FLOWMUX_SOCKET_PATH: ctl.endpoint },
      timeout: 8000,
    })
    assert.ok(stdout.trim())
  }
})
test(
  'Real CLI waits for the correct shell, preserves background focus and rejects bad roots',
  { skip: !cli, timeout: 30000 },
  async (t) => {
    let host,
      state,
      consoleText = ''
    const ctl = control(
      () => state,
      (m) => host.send(m),
      () => {},
    )
    t.after(() => {
      host?.close()
      ctl.close()
    })
    const env = {
      ...process.env,
      FLOWMUX_SOCKET_PATH: ctl.endpoint,
      FLOWMUX_DESKTOP_SOCKET: ctl.endpoint,
    }
    delete env.FLOWMUX_DESKTOP_LAYOUT
    host = require('../transport.cjs').connect(
      process.cwd(),
      (event) => {
        if (event.created) ctl.complete(event)
        if (event.spaces) state = event
        if (event.bytes) {
          consoleText += Buffer.from(event.bytes).toString()
          host.send({ op: 'ack', id: event.id })
        }
      },
      () => {},
      env,
    )
    async function until(fn) {
      for (let i = 0; i < 250; i++) {
        if (fn()) return
        await new Promise((r) => setTimeout(r, 40))
      }
      throw Error('Timed out: ' + fn)
    }
    await until(() => state)
    const current = state.current
    const call = async (args) =>
      JSON.parse(
        (
          await promisify(execFile)(cli, ['--json', ...args], {
            env,
            windowsHide: true,
            timeout: 12000,
          })
        ).stdout,
      )
    if (process.platform === 'win32') {
      const first = state.spaces[0].root.content.active
      await until(() => consoleText.includes('PowerShell'))
      host.send({
        op: 'input',
        id: first,
        data: "Write-Output ('cli'+(flowmux workspace current))\r",
      })
      await until(() => consoleText.includes('cli' + current))
    }
    const ws = (await call(['workspace', 'new', '--background', '--root', process.cwd()]))
      .workspace_created.id
    assert.equal(state.current, current)
    const second = state.spaces.find((s) => s.id === ws)
    const created = (await call(['new-tab', '--workspace', ws, '--cwd', process.cwd()]))
      .surface_created
    assert.equal(created.pane, second.focus)
    assert.ok(state.pids[created.id])
    const split = (await call(['split', 'pane:' + created.pane, '--right'])).pane_split_done
    assert.equal(state.spaces.find((s) => s.id === ws).focus, split.new_pane)
    assert.equal(state.current, current)
    await call(['focus-pane', 'pane:' + created.pane])
    await until(() => state.spaces.find((s) => s.id === ws).focus === created.pane)
    assert.equal(state.current, current)
    await assert.rejects(
      call(['workspace', 'new', '--root', require('node:path').resolve(randomUUID())]),
    )
    assert.equal(state.spaces.length, 2)
  },
)
