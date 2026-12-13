// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
module.exports = async ({ js, wait, click, count }) => {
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
  await send({ op: 'launch', team: true })
  await count('.workspace', 2)
  async function launch(agent, n) {
    await click('Pane actions')
    const title = 'Add ' + (agent === 'codex' ? 'Codex' : 'Claude') + ' Team terminal'
    const button =
      "Array.from(document.querySelectorAll('dialog button')).find(b=>b.innerText.includes(" +
      JSON.stringify(title) +
      '))'
    await wait('!!' + button)
    await js(button + '.click()')
    await count('.tab', n)
    await count('.agent-entry .agent-state[data-state=done]', n - 1)
    return js("document.querySelector('.tab.is-active').dataset.surface")
  }
  const terminal = await launch(agent, 2)
  const other = agent === 'codex' ? 'claude' : 'codex'
  const parallel = '@' + other + '-' + (await launch(other, 3)).slice(0, 8)
  const pane = await js("document.querySelector('.focused').dataset.pane")
  await send({ op: 'surface', pane, kind: 'chat', value: 'codex' })
  await wait('!!' + input)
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
  const chat = await js("document.querySelector('.tab.is-active').dataset.surface")
  await js("document.querySelector('[data-task=waiting] button').click()")
  const active = "document.querySelector('.tab.is-active')?.dataset.surface==="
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
