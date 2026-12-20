// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const { dialog } = require('electron')
const exec = require('node:util').promisify(require('node:child_process').execFile)
const path = require('node:path')
module.exports = async ({ win, state, connection, js, wait, count, capture }) => {
  const posts = []
  let slowAsset
  const embedded = require('node:http').createServer((_req, res) => {
    if (_req.url === '/slow.css') {
      slowAsset = res
      return
    }
    res.writeHead(200, { 'Content-Type': 'text/html;charset=utf-8' })
    res.end('<!doctype html><label>연결된 문서<br><textarea rows="4" cols="32"></textarea></label>')
  })
  await new Promise((resolve) => embedded.listen(0, '127.0.0.1', resolve))
  const otherOrigin = 'http://127.0.0.1:' + embedded.address().port
  const server = require('node:http').createServer((req, res) => {
    if (req.url === '/submit') {
      let body = ''
      req.on('data', (part) => (body += part))
      req.on('end', () => {
        posts.push(body)
        res.end('<title>Saved</title>Saved')
      })
      return
    }
    res.writeHead(200, { 'Content-Type': 'text/html;charset=utf-8' })
    if (req.url === '/frames')
      return res.end(
        '<!doctype html><title>Review</title><h2>Review</h2><iframe width="420" height="300" src="/inline"></iframe>',
      )
    if (req.url === '/inline')
      return res.end(
        '<!doctype html><label>Project notes<br><input></label><br><iframe width="380" height="160" src="' +
          otherOrigin +
          '/draft"></iframe>',
      )
    res.end(
      '<!doctype html><title>Project notes</title><style>body{margin:40px;color:#26334b;font:16px system-ui}textarea{font:inherit;padding:12px;width:80%;height:120px}</style><h2>Project notes</h2><form action="/submit" method="POST"><textarea name="note"></textarea></form>',
    )
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  const base = 'http://127.0.0.1:' + server.address().port
  const windows = process.platform === 'win32'
  const cli = process.env.FLOWMUX_TEST_CLI || path.resolve('bin/cli/flowmux.exe')
  const terminal = state().spaces[0].root
  const env = {
    ...process.env,
    FLOWMUX_SOCKET_PATH: windows
      ? connection.control.replace('pipe\\flowmux-', 'pipe\\flowmux-origin-')
      : path.join(path.dirname(connection.control), 'origin'),
  }
  if (windows) env.FLOWMUX_CLI_TOKEN = connection.token
  const cmd = async (...args) =>
    (await exec(cli, args, { env, windowsHide: true, timeout: 15000 })).stdout.trim()
  const open = async (route) => {
    const result = JSON.parse(
      await cmd('browser', 'open', base + route, '--pane', terminal.id, '--json'),
    ).browser_pane_opened
    await wait(
      "document.querySelector('.web-pane input[aria-label=Address]')?.value===" +
        JSON.stringify(base + route),
    )
    assert.equal(await cmd('browser', 'wait', 'pane:' + result.pane, '--url', route), 'true')
    return {
      pane: result.pane,
      view: win.contentView.children.find((v) => v.webContents?.getURL() === base + route),
    }
  }
  const heading = (title) =>
    wait("document.querySelector('dialog h2')?.textContent===" + JSON.stringify(title))
  const button = (title) =>
    js(
      "Array.from(document.querySelectorAll('dialog button')).find(b=>b.innerText===" +
        JSON.stringify(title) +
        ').click()',
    )
  const close = () =>
    js(
      'document.querySelector(\'.pane:has(.web-pane) .tab.is-active button[aria-label="Close tab"]\').click()',
    )
  const real = dialog.showMessageBoxSync
  const confirmations = [],
    choices = []
  // Only substitute the synchronous OS button. Chromium dispatches the real
  // beforeunload event, and the app's close sheets use the actual renderer.
  dialog.showMessageBoxSync = (owner, options) => {
    confirmations.push({ owner, options })
    return choices.shift() ?? 0
  }
  try {
    const { pane, view } = await open('/draft')
    const wc = view.webContents
    wc.setBackgroundThrottling(false)
    const draft = () => wc.executeJavaScript("document.querySelector('textarea').value")
    await wc.executeJavaScript(
      "document.querySelector('textarea').value='first edit';window.onbeforeunload=()=> 'do not display page text';true",
      true,
    )
    await js(
      "(()=>{const field=document.querySelector('.web-pane input[aria-label=Address]');field.focus();field.value=" +
        JSON.stringify(base + '/next') +
        ';field.form.requestSubmit()})()',
    )
    await wait(
      "document.querySelector('.web-pane input[aria-label=Address]').value===" +
        JSON.stringify(base + '/draft'),
    )
    assert.equal(confirmations.length, 1)
    const { owner, options } = confirmations[0]
    assert.equal(owner, win)
    assert.equal(options.cancelId, 0)
    assert.equal(options.defaultId, 0)
    assert.match(options.detail, /127\.0\.0\.1/)
    assert.doesNotMatch(options.detail, /do not display/)
    assert.equal(await draft(), 'first edit')
    // Deliver the shell's tab stream request after the close sheet has gone away.
    await js(`{
      const devices = navigator.mediaDevices
      const get = devices.getUserMedia
      devices.getUserMedia = async options => {
        devices.getUserMedia = get
        await new Promise(resolve => { window.requestLateStream = resolve })
        try {
          const stream = await get.call(devices, options)
          window.streamResult = 'allowed'
          return stream
        } catch (error) {
          window.streamResult = 'denied'
          throw error
        }
      }
      true
    }`)
    await close()
    await heading('Close tab?')
    await wait('!!window.requestLateStream')
    await button('Cancel')
    await count('dialog', 0)
    await js('window.requestLateStream()')
    await wait("window.streamResult || document.querySelector('dialog h2')?.textContent")
    assert.equal(
      await js("window.streamResult || document.querySelector('dialog h2').textContent"),
      'denied',
    )
    console.log('Dismissed close sheet rejected late tab capture without a site permission dialog')
    await close()
    await heading('Close tab?')
    await button('Close')
    await heading('Leave site?')
    assert.equal(await js('document.activeElement.innerText'), 'Cancel')
    await capture('browser-leave')
    await button('Cancel')
    await count('dialog', 0)
    assert.equal(await draft(), 'first edit')
    const other = await open('/second')
    assert.equal(other.pane, pane)
    await count('.tab', 3)
    const otherWc = other.view.webContents
    await otherWc.executeJavaScript(
      "document.querySelector('textarea').value='second edit';window.guard=e=>{e.preventDefault();e.returnValue='' };window.addEventListener('beforeunload',window.guard);true",
      true,
    )
    const cancelled = assert.rejects(cmd('close-pane', pane), /cancel/i)
    await heading('Leave 2 tabs?')
    assert.equal(
      (await js("document.querySelector('dialog p').innerText")).split('127.0.0.1').length,
      2,
    )
    await button('Cancel')
    await cancelled
    await count('.tab', 3)
    assert.equal(await draft(), 'first edit')
    assert.equal(
      await otherWc.executeJavaScript("document.querySelector('textarea').value"),
      'second edit',
    )
    await close()
    await heading('Close tab?')
    await button('Close')
    await heading('Leave site?')
    await otherWc.executeJavaScript("window.removeEventListener('beforeunload',window.guard);true")
    await otherWc.loadURL(base + '/replacement')
    await button('Leave')
    await wait("document.querySelector('[role=alert]')?.innerText.includes('browser page changed')")
    assert.equal(
      await js("document.querySelector('[role=alert]').innerText"),
      'The browser page changed. Close it again to review.',
    )
    await count('[role=alert]', 0)
    await count('.tab', 3)
    assert.equal(otherWc.getURL(), base + '/replacement')
    await otherWc.executeJavaScript("window.onbeforeunload=()=> 'new draft';true", true)
    await close()
    await heading('Close tab?')
    await button('Close')
    await heading('Leave site?')
    await button('Leave')
    await count('.tab', 2)
    assert.ok(otherWc.isDestroyed())
    assert.equal(await draft(), 'first edit')
    choices.push(1)
    await wc.executeJavaScript("document.querySelector('form').requestSubmit();true", true)
    assert.equal(await cmd('browser', 'wait', 'pane:' + pane, '--url', '/submit'), 'true')
    assert.deepEqual(posts, ['note=first+edit'])
    assert.equal(confirmations.length, 2)
    await wc.loadURL(base + '/frames')
    const inline = wc.mainFrame.frames[0]
    const nested = inline.frames[0]
    assert.equal(inline.origin, wc.mainFrame.origin)
    assert.equal(nested.origin, otherOrigin)
    assert.notEqual(nested.origin, wc.mainFrame.origin)
    assert.deepEqual(
      await nested.executeJavaScript(`[typeof require,typeof process,typeof window.flowmux,
      window.prompt.name,window.confirm.name,window.alert.name]`),
      ['undefined', 'undefined', 'undefined', 'prompt', 'confirm', 'alert'],
    )
    await inline.executeJavaScript("document.querySelector('input').value='Local notes';true", true)
    await nested.executeJavaScript(
      "document.querySelector('textarea').value='저장 전 초안';true",
      true,
    )
    await nested.executeJavaScript(`{
      const frame=document.createElement('iframe')
      frame.srcdoc='<input value="작업 중"><link rel="stylesheet" href="/slow.css">'
      document.body.append(frame)
      true
    }`)
    for (let i = 0; !slowAsset && i < 100; i++)
      await new Promise((resolve) => setTimeout(resolve, 30))
    assert.ok(slowAsset)
    assert.ok(wc.isLoading())
    const loadingFrame = nested.frames[0]
    await loadingFrame.executeJavaScript("window.onbeforeunload=()=> 'private draft';true", true)
    assert.notEqual(await loadingFrame.executeJavaScript('document.readyState'), 'complete')
    const cancelNested = cmd('close-pane', pane).then(
      () => '',
      (error) => error.message,
    )
    await Promise.race([
      heading('Leave site?'),
      cancelNested.then((error) => {
        throw Error(error || 'Closed a dirty embedded document')
      }),
    ])
    const warning = await js("document.querySelector('dialog p').innerText")
    assert.ok(warning.includes(new URL(base).host))
    assert.ok(!warning.includes(new URL(otherOrigin).host))
    assert.doesNotMatch(warning, /private draft|저장 전 초안/)
    await capture('browser-nested-leave')
    await button('Cancel')
    assert.match(await cancelNested, /cancel/i)
    assert.equal(
      await nested.frames[0].executeJavaScript("document.querySelector('input').value"),
      '작업 중',
    )
    slowAsset.writeHead(200, { 'Content-Type': 'text/css' })
    slowAsset.end('body { color: black; }')
    console.log('Cancelling with an unfinished stylesheet kept the nested form and its input')
    assert.equal(
      await nested.executeJavaScript("document.querySelector('textarea').value"),
      '저장 전 초안',
    )
    await loadingFrame.executeJavaScript('window.onbeforeunload=null;true')
    await inline.executeJavaScript('window.onbeforeunload=e=>e.preventDefault();true', true)
    await close()
    await heading('Close tab?')
    await button('Close')
    await heading('Leave site?')
    await button('Cancel')
    await count('dialog', 0)
    assert.equal(
      await inline.executeJavaScript("document.querySelector('input').value"),
      'Local notes',
    )
    await close()
    await heading('Close tab?')
    await button('Close')
    await heading('Leave site?')
    await assert.rejects(cmd('close-pane', pane), /busy|changed/i)
    await inline.executeJavaScript(`new Promise(resolve=>{
      const child=document.querySelector('iframe')
      child.onload=()=>resolve(true)
      child.src=child.src+'?updated'
    })`)
    assert.equal(inline.frames[0].url, otherOrigin + '/draft?updated')
    await button('Leave')
    await wait("document.querySelector('[role=alert]')?.innerText.includes('browser page changed')")
    await count('.tab', 2)
    assert.ok(!wc.isDestroyed())
    await inline.executeJavaScript('window.onbeforeunload=null;true')
    await cmd('close-pane', pane)
    await count('.web-pane', 0)
    assert.ok(wc.isDestroyed())
    console.log(
      'Same-origin and nested cross-origin drafts survived cancellation, then the clean frame tree closed',
    )
    console.log(
      'Navigation cancellation, close sheet, multi-tab CLI cancellation, stale approval, form POST once and clean close passed',
    )
  } finally {
    dialog.showMessageBoxSync = real
    server.closeAllConnections()
    server.close()
    embedded.closeAllConnections()
    embedded.close()
  }
}
