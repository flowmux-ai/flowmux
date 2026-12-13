// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const path = require('node:path')
const fs = require('node:fs/promises')
const folder = process.env.FLOWMUX_DESKTOP_PROFILE
module.exports = async ({ win, js, wait, count, context, state, capture }) => {
  const click = async (label, scope = '.ssh-bar') => {
    const q =
      '[...document.querySelectorAll(' +
      JSON.stringify(scope + ' button') +
      ')].find(b=>b.innerText.trim()===' +
      JSON.stringify(label) +
      '&&!b.disabled)'
    await wait(q + '!=null')
    await js(q + '.click()')
  }
  const open = async () => {
    await context('.workspace.active')
    await wait('document.querySelector("dialog")?.innerText.includes("New SSH Workspace")')
    await click('New SSH Workspace', 'dialog')
    await count('dialog.ssh', 1)
  }
  const submit = (fields) =>
    js(
      '(()=>{const f=document.querySelector("dialog form");for(const [k,v] of Object.entries(' +
        JSON.stringify(fields) +
        '))f.elements.namedItem(k)[typeof v==="boolean"?"checked":"value"]=v;f.requestSubmit()})()',
    )
  await require('./ssh-session.cjs')({
    folder,
    verifyPorts: async (ssh, remote) => {
      await open()
      await submit({ ...ssh, name: 'Development' })
      await count('.ssh-bar[data-state=connected]', 1)
      await wait(
        'document.querySelector(".workspace.active .ws-path")?.textContent==="SSH-test-remote"',
      )
      await open()
      await wait(
        'document.querySelector(".ssh-fields [role=status]")?.innerText.includes("loaded")',
      )
      assert.equal(
        await js('document.querySelector(".ssh-fields input[name=host]").value'),
        ssh.host,
      )
      assert.equal(
        await js('document.querySelector(".ssh-fields input[name=name]").value'),
        'Development',
      )
      assert.equal(
        await js('document.querySelector(".ssh-fields input[name=tmux]").checked'),
        ssh.tmux,
      )
      await capture('ssh-history')
      await click('Cancel', 'dialog')
      await open()
      await js(
        '(()=>{const el=document.querySelector(".ssh-fields input[name=host]");el.value="manual";el.dispatchEvent(new Event("input",{bubbles:true}))})()',
      )
      await wait(
        'document.querySelector(".ssh-fields [role=status]")?.innerText.includes("remembered")',
      )
      assert.equal(
        await js('document.querySelector(".ssh-fields input[name=host]").value'),
        'manual',
      )
      assert.equal(await js('document.querySelector(".ssh-fields input[name=cwd]").value'), '')
      await click('Cancel', 'dialog')
      await click('Ports')
      await count('dialog.ssh-ports', 1)
      await submit({ remote: '0' })
      await count('dialog [role=alert]', 1)
      await submit({ remote: String(remote) })
      await count('.ssh-port', 1)
      const local = await js(
        'Number(document.querySelector(".ssh-port span").innerText.split("local ")[1])',
      )
      assert.ok(local > 0)
      await capture('ssh-ports')
      await click('Open preview', 'dialog')
      await count('.tab.is-active [role=tab][title="Flowmux SSH preview"]', 1)
      await wait(
        'document.querySelector(".workspace.active .ws-path")?.textContent==="Browser-Flowmux SSH preview"',
      )
      const view = win.contentView.children.find(
        (v) => v.webContents?.getURL() === 'http://127.0.0.1:' + local + '/',
      )
      assert.ok(view?.getVisible())
      const page = view.webContents
      assert.match(
        await view.webContents.executeJavaScript('document.body.innerText'),
        /isolated Linux test server/,
      )
      if (process.env.FLOWMUX_CAPTURE) {
        // Wake only the isolated preview's compositor in this hidden test.
        const { width, height } = view.getBounds()
        assert.ok(width > 100 && height > 100)
        page.setBackgroundThrottling(false)
        try {
          page.invalidate()
          await capture('ssh-preview-content', page)
        } finally {
          page.setBackgroundThrottling(true)
        }
      }
      await click('Ports')
      await count('dialog.ssh-ports', 1)
      await capture('ssh-preview')
      assert.equal(view.getVisible(), false)
      await js(
        'document.querySelector("dialog").dispatchEvent(new Event("cancel",{cancelable:true}))',
      )
      assert.match(
        state().spaces[1].root.content.surfaces.at(-1).kind.initial_url,
        /^flowmux-ssh-preview:\/\//,
      )
      // The layout is written after the state update.
      let saved = ''
      for (let i = 0; i < 100 && !saved.includes('flowmux-ssh-preview://'); i++) {
        if (i) await new Promise((resolve) => setTimeout(resolve, 50))
        saved = await fs.readFile(path.join(folder, 'layout.json'), 'utf8')
      }
      assert.ok(saved.includes('flowmux-ssh-preview://'))
      assert.ok(!saved.includes('127.0.0.1:' + local))
      await click('Disconnect')
      await count('.ssh-bar[data-state=disconnected]', 1)
      await count('.web-pane', 0)
      assert.ok(page.isDestroyed())
      await click('Ports')
      await wait('document.querySelector(".ssh-port span")?.innerText.includes("inactive")')
      await js(
        'document.querySelector("dialog").dispatchEvent(new Event("cancel",{cancelable:true}))',
      )
      await click('Connect')
      await count('.ssh-bar[data-state=connected]', 1)
      await click('Ports')
      await click('Open preview', 'dialog')
      await count('.tab.is-active [role=tab][title="Flowmux SSH preview"]', 1)
      await click('Ports')
      await click('Remove', 'dialog')
      await count('.web-pane', 0)
      await count('dialog', 0)
      await click('Disconnect')
      await count('.ssh-bar[data-state=disconnected]', 1)
      console.log(
        'SSH login, form history, forwarding, preview binding, disconnect, restoration and removal passed',
      )
    },
  })
}
