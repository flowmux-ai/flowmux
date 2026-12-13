// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const delay = require('node:timers/promises').setTimeout

module.exports = async ({ js, wait, count, state, capture, click }) => {
  const file = (name) => path.join(process.env.FLOWMUX_DESKTOP_PROFILE, name)
  const original = state().spaces[0]
  const pids = state().pids
  const shell = process.env.FLOWMUX_TEST_GTK_SHELL
  const row = shell
    ? 'document.querySelector(' + JSON.stringify('.people button[title$="' + shell + '"]') + ')'
    : 'document.querySelector(".agent-entry[title^=Handoff]")'
  if (shell) {
    await click('Agent sessions')
    await wait(row + '?.disabled===false')
    await count('.agent-entry', 0)
    await capture('hosted-shells')
  }
  const open = async () => {
    await wait(row + '?.disabled===false')
    await js(row + '.click()')
    await count('dialog.handoff', 1)
    await wait('document.activeElement.matches("dialog.handoff select")')
  }
  await open()
  assert.equal(await js('document.querySelector("dialog h2").innerText'), 'Move agent to…')
  assert.equal(await js('document.querySelector("dialog select").value'), original.focus)
  assert.equal(await js('document.querySelector("dialog select").options.length'), 2)
  await capture(shell ? 'move-shell' : 'move-agent')
  await js('document.querySelector("dialog button[type=button]").click()')
  await count('dialog', 0)
  assert.deepEqual(state().pids, pids)

  for (const n of shell ? [1] : [1, 2, 3, 4]) {
    if (n === 2) {
      await click('Agents bar')
      await count('.agents-bar .agent-entry', 1)
      await capture('hosted-bar')
    }
    if (n === 3) {
      await click('Agents bar')
      await count('.agents .agent-entry', 1)
    }
    if (n === 4) {
      await js(`(()=>{
        const dataTransfer=new DataTransfer()
        ${row}.dispatchEvent(new DragEvent('dragstart',{bubbles:true,dataTransfer}))
        document.querySelector('.pane').dispatchEvent(new DragEvent('drop',{bubbles:true,dataTransfer}))
      })()`)
    } else {
      await open()
      if (n === 3) {
        fs.writeFileSync(file('dialog-open'), '')
        await wait('document.querySelector("dialog button[type=submit]")?.disabled===true')
        await count('dialog [role=alert]', 1)
        await js('document.querySelector("dialog button[type=button]").click()')
        await count('dialog', 0)
        assert.deepEqual(state().pids, pids)
        await open()
        assert.equal(await js('document.querySelector("dialog h2").innerText'), 'Open agent in…')
        await capture('open-agent')
      }
      if (n === 2)
        await js(
          '(()=>{const s=document.querySelector("dialog select");s.value="";s.dispatchEvent(new Event("change",{bubbles:true}))})()',
        )
      await js('document.querySelector("dialog form").requestSubmit()')
    }
    await count('dialog', 0)
    await wait(row + '?.getAttribute("aria-current")==="true"')
    const next = state()
    const [id] = Object.keys(next.pids).filter((id) => !(id in pids))
    assert.ok(id)
    assert.equal(next.spaces.length, n === 2 ? 2 : 1)
    assert.equal(next.spaces.at(-1).root.content.active, id)
    assert.equal(next.spaces[0].root.content.surfaces.length, n === 2 ? 1 : 2)
    await js(row + '.click()')
    await count('dialog', 0)
    assert.equal(Object.keys(state().pids).length, 2)
    const data = 'proof=$proof-d; echo "$proof-$$" > receipt-' + n + '\r'
    await js('window.flowmux.send(' + JSON.stringify({ op: 'input', id, data }) + ')')
    for (let i = 0; i < 300 && !fs.existsSync(file('returned-' + n)); i++) await delay(50)
    assert.ok(fs.existsSync(file('returned-' + n)))
    await wait(row + '?.getAttribute("aria-current")==="false"')
    assert.deepEqual(state().pids, pids)
    assert.equal(state().spaces.length, 1)
    assert.equal(state().current, original.id)
  }
  fs.writeFileSync(file('verified'), 'ok')
}
