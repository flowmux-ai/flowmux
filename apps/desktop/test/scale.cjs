// SPDX-License-Identifier: GPL-3.0-or-later
// Keep the same terminals alive as we add workspaces, chat tabs and provider processes.
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')

module.exports = async ({ win, js, wait, sample, state }) => {
  const send = (q) => js('window.flowmux.send(' + JSON.stringify(q) + ')')
  const active = "document.querySelector('.tab.is-active')?.dataset.surface"
  const initial = () => state().spaces[0]
  async function measure(stage, shells) {
    await sample(stage, shells)
    if (process.env.FLOWMUX_TEST_VISIBLE === '1') {
      assert.ok(win.isVisible())
      console.log(stage, 'focused', win.isFocused())
    }
  }
  await wait(() => js("!!document.querySelector('.xterm-screen')"))
  const first = await js(active)
  const originalPid = state().pids[first]
  if (process.env.FLOWMUX_BENCH_MAX_HISTORY === '1') {
    const options = await js("window.flowmux.service({op:'options',options:{scrollback_lines:1000000}})")
    assert.equal(options.scrollback_lines, 1000000)
  }
  await measure('idle', 1)
  const chats = []
  for (const [category, n, action] of [
    ['tabs', 11, 'Add tab'],
    ['workspaces', 11, 'New workspace'],
    ['chats', 8],
  ]) {
    const times = []
    for (let i = 0; i < n; i++) {
      const previous = await js(active)
      const start = performance.now()
      if (category === 'chats') {
        const { spaces, current } = state()
        const pane = spaces.find((w) => w.id === current).focus
        await send({ op: 'surface', pane, kind: 'chat', value: 'codex' })
      } else await js(`document.querySelector('[aria-label="${action}"]').click()`)
      const target = category === 'chats' ? '.compose textarea' : '.xterm-screen'
      await js(`new Promise((resolve, reject) => {
        const timeout = setTimeout(() => reject(Error("Tab did not open")), 5000)
        const ready = () => {
          const current = ${active}
          if (current && current !== '${previous}' && document.querySelector('${target}')?.offsetHeight) {
            clearTimeout(timeout)
            resolve()
          } else requestAnimationFrame(ready)
        }
        ready()
      })`)
      times.push(performance.now() - start)
      if (category === 'chats') chats.push(await js(active))
      await delay(150)
    }
    console.log(category, 'open ms', times.map(Math.round).join(' '))
    await measure(category, category === 'tabs' ? 12 : 23)
  }
  assert.equal(initial().root.content.surfaces.length, 12)
  assert.equal(state().spaces.length, 12)
  assert.equal(new Set(chats).size, 8)
  await js("window.updates=0; window.addEventListener('view-update', () => window.updates++)")
  const started = performance.now()
  for (const id of chats) {
    await send({ op: 'activate', id })
    await wait(() => js(active + "==='" + id + "'"))
    await js(`{
      const input = document.querySelector('.compose textarea')
      input.focus()
      document.execCommand('insertText', false, 'Later message')
    }`)
    await js(`document.querySelector('button[aria-label="Send"]').click()`)
    await wait(() => js("document.querySelector('.conversation')?.innerText.includes('Later response')"))
  }
  await wait(() => js("document.querySelectorAll('.agent-entry').length === 8"))
  console.log('Chat updates', await js('window.updates'), 'elapsed ms', Math.round(performance.now() - started))
  await measure('agents', 23)
  for (const id of chats) await js('window.flowmux.service(' + JSON.stringify({ op: 'endChat', id }) + ')')
  await send({ op: 'activate', id: first })
  await wait(() => js(active + "==='" + first + "'"))
  await send({ op: 'closeWorkspaces', workspaces: state().spaces.slice(1).map((w) => w.id) })
  for (const tab of initial().root.content.surfaces)
    if (tab.id !== first) await send({ op: 'close', id: tab.id })
  await wait(() => state().spaces.length === 1 && Object.keys(state().pids).length === 1)
  assert.equal(state().pids[first], originalPid)
  await measure('settled', 1)
}
