// SPDX-License-Identifier: GPL-3.0-or-later
// Two loopback origins. No account, credentials or external sites are involved.
const http = require('node:http')
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async function checkReturn({ win, js, count, capture, context, base, open, cmd, p }) {
  let submissions = 0
  const provider = http.createServer((req, res) => {
    if (req.url === '/choose' && req.method === 'POST') {
      submissions++
      res.writeHead(303, { Location: '/finish' })
      return res.end()
    }
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
    if (req.url === '/finish')
      return res.end(`<!doctype html><title>Finished</title>
      <script>opener.postMessage("selected",${JSON.stringify(base)});window.close()</script>`)
    res.end(`<!doctype html><title>Choose workspace</title><style>body{margin:32px;font:16px system-ui}button{padding:8px 14px;font:inherit}</style>
      <h2>Choose workspace</h2><form method="post" action="/choose"><button>Continue</button></form>
      <button onclick="window.close()">Cancel</button>`)
  })
  await new Promise((resolve) => provider.listen(0, '127.0.0.1', resolve))
  const origin = 'http://127.0.0.1:' + provider.address().port
  const current = async () => JSON.parse(await cmd('snapshot', p, '--compact')).page.surface_id
  const activate = async (id) => {
    await js('window.flowmux.send(' + JSON.stringify({ op: 'activate', id }) + ')')
    await count('.tab.is-active[data-surface="' + id + '"]', 1)
  }
  const click = async (name) => {
    const ref = Object.keys(
      JSON.parse(await cmd('find', p, '--dense', '--role', 'button', '--name', name, '--exact'))
        .refs,
    )[0]
    assert.ok(ref, name)
    // The button may synchronously close its own renderer. Never retry a POST.
    const receipt = JSON.parse(await cmd('click', p, ref, '--receipt'))
    assert.equal(receipt.automatic_retry, false)
    console.log(name, receipt.status, receipt.error)
    assert.equal(receipt.error, null)
    if (name === 'Cancel')
      assert.ok(['control_changed', 'input_delivered'].includes(receipt.status))
  }
  try {
    const opener = await current()
    const parent = win.contentView.children.find(
      (v) => v.webContents?.getURL() === base + '/a',
    ).webContents
    await open(base + '/b')
    await count('.tab', 3)
    assert.equal(await cmd('wait', p, '--url', '/b'), 'true')
    const sibling = await current()
    assert.notEqual(opener, sibling)
    await activate(opener)
    await parent.executeJavaScript(`{
      const origin=${JSON.stringify(origin)}
      const action=document.createElement('button')
      action.textContent='Choose workspace'
      action.onclick=()=>{
        field.focus()
        field.setSelectionRange(2,4)
        window.selectionPopup=window.open(origin+'/start','workspace-child')
      }
      field.value='보관할 초안'
      window.received=0
      window.addEventListener('message',event=>{
        if(event.origin===origin && event.source===window.selectionPopup && event.data==='selected'){
          window.received++
          document.querySelector('#status').textContent='Workspace selected'
        }
      })
      document.querySelector('main').prepend(action)
      true
    }`)
    const launch = async () => {
      await click('Choose workspace')
      await count('.tab', 4)
      assert.equal(await cmd('wait', p, '--url', '/start'), 'true')
      await count('.tab.is-active [role=tab][title="Choose workspace"]', 1)
      const view = win.contentView.children.find(
        (v) => v.webContents?.getURL() === origin + '/start',
      )
      assert.ok(view?.getVisible())
      assert.deepEqual(
        await view.webContents.executeJavaScript(
          '[!!window.opener,typeof require,typeof process,typeof window.flowmux]',
        ),
        [true, 'undefined', 'undefined', 'undefined'],
      )
      return view.webContents
    }
    const returned = async () => {
      await count('.tab', 3)
      assert.equal(
        await current(),
        opener,
        'Popup must return to its live opener, not the adjacent tab',
      )
      assert.equal(await cmd('url', p), base + '/a')
      assert.deepEqual(
        await parent.executeJavaScript(
          '[field.value,document.activeElement===field,field.selectionStart,field.selectionEnd]',
        ),
        ['보관할 초안', true, 2, 4],
      )
    }
    await launch()
    await click('Cancel')
    await returned()
    assert.equal(submissions, 0)
    assert.equal(await parent.executeJavaScript('received'), 0)
    await launch()
    await click('Continue')
    await returned()
    for (let i = 0; i < 50 && !(await parent.executeJavaScript('received')); i++) await delay(30)
    assert.equal(await parent.executeJavaScript('received'), 1)
    assert.equal(submissions, 1)
    assert.equal(await cmd('wait', p, '--text', 'Workspace selected'), 'true')
    // The shell's capturePage omits native child views. With a menu open,
    // the regular app compositor shows the document under the overlay.
    await context('.pane:not(:has(.web-pane)) .tab.is-active')
    await count('dialog.menu', 1)
    await count('.page-underlay', 1)
    await capture('browser-opener-return')
    await js("document.querySelector('dialog.menu').dispatchEvent(new Event('cancel'))")
    await count('dialog', 0)
    await count('.page-underlay', 0)
    await activate(opener)
    console.log(
      'Cancel and cross-origin POST with 303 and postMessage both restored the non-adjacent opener, draft and selection',
    )
    const delayed = await launch()
    await activate(sibling)
    await delayed.executeJavaScript('window.close()').catch(() => {})
    await count('.tab', 3)
    assert.equal(await current(), sibling)
    assert.equal(await cmd('url', p), base + '/b')
    console.log('Background popup close did not steal focus from the selected sibling')
  } finally {
    provider.closeAllConnections()
    provider.close()
  }
}
