// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const fs = require('node:fs'),
  path = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async ({ js, wait, count, context, capture, click }) => {
  const parent = '31fb54ca-ac7c-43eb-a449-1cf605d73528',
    child = '2a2b0266-c3c6-42c7-9c81-fb56b83d92df'
  const win = process.platform === 'win32'
  const provider = process.env.FLOWMUX_TEST_NATIVE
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
  await send({ op: 'input', id: source, data: cmd + '\r' })
  await ready('waiting')
  const state = (status) =>
    wait("!!document.querySelector('.agent-state[data-state=" + status + "]')")
  const waiting = provider === 'codex' ? 'working' : 'blocked'
  await state(waiting)
  await send({ op: 'titleSignal', id: source, title: 'Gemini • Done' })
  await delay(3400)
  await state(waiting)
  await context('.screen')
  await wait(menu + '?.disabled===true')
  await capture('native-' + provider + '-wait')
  await cancel()
  await count('dialog', 0)
  signal('settle')
  await ready('parent-ready')
  await state('done')
  await context('.screen')
  await wait(menu + '?.disabled===false')
  await capture('native-' + provider + '-menu')
  await js(menu + '.click()')
  await count('.tab', 2)
  await ready('child-ready')
  assert.equal(
    fs.readFileSync(file('child-ready'), 'utf8'),
    provider === 'codex' ? 'fork ' + parent : '--resume ' + parent + ' --fork-session',
  )
  await click('Session Flow')
  await count('.flow-strip button[data-live=true]', 2)
  await count('.flow-strip line', 1)
  await wait(
    "document.querySelector('.flow-strip [aria-current=true]')?.dataset.id===" +
      JSON.stringify(child),
  )
  await capture('native-' + provider + '-flow')
  await js('document.querySelector(\'.flow-strip [data-id="' + parent + '"]\').click()')
  await wait("document.querySelector('.tab.is-active').dataset.surface===" + JSON.stringify(source))
  await context('.screen')
  await wait(menu + '?.disabled===false')
  signal('end-parent')
  await ready('ended')
  await count('.flow-strip line', 0)
  await js(menu + '.click()')
  await delay(550)
  await count('.tab', 2)
  signal('exit')
  console.log(
    provider,
    'active-turn guard, native fork, parent focus and stale context action passed',
  )
}
