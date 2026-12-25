// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async ({ win, js, count, capture, base, open, cmd, p, releaseScript }) => {
  const page = win.contentView.children.find(
    (v) => v.webContents?.getURL() === base + '/a',
  ).webContents
  const evaluate = (code) => page.executeJavaScript(code)
  const status = async (...flags) => JSON.parse(await cmd(...flags, 'dialog', p, 'status')).dialog
  const diagnose = async () => JSON.parse(await cmd('diagnose', p))
  const answer = async (...args) => JSON.parse(await cmd('dialog', p, ...args))
  const cancel = async () =>
    js(
      "document.querySelector('dialog.page-dialog').dispatchEvent(new Event('cancel',{cancelable:true}))",
    )
  const submit = async () => js("document.querySelector('dialog.page-dialog form').requestSubmit()")
  const closed = async () => {
    await count('dialog', 0)
    await count('.page-underlay', 0)
    assert.equal(await status(), null)
  }
  const shown = async (kind) => {
    await count('dialog.page-dialog', 1)
    const dialog = await status()
    assert.equal(dialog.kind, kind)
    assert.equal(await js("document.querySelector('.page-dialog h2').innerText"), '127.0.0.1 says')
    assert.equal(await js("document.querySelector('.page-dialog p').textContent"), dialog.message)
    return dialog
  }
  assert.equal(await status(), null)
  assert.equal((await diagnose()).pending_dialog, false)
  await evaluate(`{
    const button=document.createElement('button')
    button.textContent='Rename project'
    button.onclick=()=>{window.result=prompt('Project name','Project A')}
    document.querySelector('main').prepend(button)
    true
  }`)
  const snap = JSON.parse(await cmd('snapshot', p, '--compact'))
  const pin = ['--surface', snap.page.surface_id]
  const ref = Object.keys(snap.refs).find((ref) => snap.refs[ref].name === 'Rename project')
  assert.ok(ref)
  const receipt = JSON.parse(await cmd('click', p, ref, '--receipt', '--expect-text', 'never'))
  assert.equal(receipt.status, 'dialog_pending', JSON.stringify(receipt))
  assert.equal(receipt.error, null)
  assert.equal(receipt.outcome_met, null)
  assert.ok(receipt.events.some((e) => e.kind === 'dialog'))
  const prompt = await shown('prompt')
  assert.equal(prompt.default_text, 'Project A')
  assert.equal(await js('document.activeElement.value'), 'Project A')
  assert.equal(await js('document.activeElement.selectionEnd'), 9)
  const report = await diagnose()
  assert.equal(report.pending_dialog, true)
  assert.equal(report.native_input.environment_ready, false)
  assert.equal(report.native_input.reason, 'dialog_pending')
  assert.equal(report.control.action_in_progress, false)
  await assert.rejects(answer('dismiss', 'stale'), /stale/i)
  await assert.rejects(cmd('click', p, ref), /pending/i)
  assert.equal((await status()).id, prompt.id)
  await capture('browser-prompt')
  assert.deepEqual(await answer('accept', prompt.id, '--text', '변경된 제목'), { dialog: null })
  await closed()
  assert.equal(await evaluate('window.result'), '변경된 제목')
  await assert.rejects(answer('dismiss', prompt.id), /stale/i)
  console.log(
    'Prompt receipt, diagnostics, stale response, pending input guard and CLI reply passed',
  )
  const batch = JSON.parse(await cmd('run', p, JSON.stringify([['click', ref], ['title']])))
  assert.equal(batch.stopped?.reason, 'dialog_pending', JSON.stringify(batch))
  assert.equal(batch.steps[1].status, 'not_run')
  await shown('prompt')
  await js("document.querySelector('.page-dialog input').value='사용자 입력'")
  await submit()
  await closed()
  assert.equal(await evaluate('window.result'), '사용자 입력')
  const confirm = evaluate("confirm('Save these changes?')")
  const question = await shown('confirm')
  await assert.rejects(answer('accept', question.id, '--text', 'not a prompt'), /only valid/i)
  await count('.page-dialog button', 2)
  assert.equal(await js('document.activeElement.textContent'), 'OK')
  await capture('browser-confirm')
  await cancel()
  assert.equal(await confirm, false)
  await closed()
  const alert = evaluate("alert('Saved <b>locally</b>'); true")
  await shown('alert')
  await count('.page-dialog b', 0)
  await count('.page-dialog button', 1)
  await submit()
  assert.equal(await alert, true)
  await closed()
  const saved = evaluate("alert('Project A saved.\\nYou can close this tab.'); true")
  await shown('alert')
  await capture('browser-alert')
  await cancel()
  assert.equal(await saved, true)
  await closed()
  const frames = await evaluate(`(async()=>{
    const add=(html,sandbox)=>{
      const el=document.createElement('iframe')
      if(sandbox) el.sandbox='allow-same-origin'
      el.srcdoc=html
      const loaded=new Promise(resolve=>el.onload=()=>resolve(el))
      document.body.append(el)
      return loaded
    }
    window.embedded=await add('<label>Project details</label><iframe srcdoc="Notes"></iframe>')
    const restricted=await add('Restricted',true)
    const custom=await add('<script>window.confirm=()=>42</script>')
    const child=embedded.contentWindow
    return [child.origin,child.prompt===prompt,child.frames[0].alert===alert,
            restricted.contentWindow.prompt===prompt,custom.contentWindow.confirm(),
            typeof child.require, typeof child.process, typeof child.flowmux]
  })()`)
  assert.deepEqual(frames, [base, true, true, false, 42, 'undefined', 'undefined', 'undefined'])
  const rename = evaluate("embedded.contentWindow.prompt('Rename embedded project','First')")
  const embeddedPrompt = await shown('prompt')
  assert.equal(embeddedPrompt.default_text, 'First')
  await capture('browser-frame-prompt')
  await answer('accept', embeddedPrompt.id, '--text', '두 번째')
  assert.equal(await rename, '두 번째')
  await closed()
  const nestedQuestion = evaluate(
    "embedded.contentWindow.frames[0].confirm('Save embedded changes?')",
  )
  await shown('confirm')
  await cancel()
  assert.equal(await nestedQuestion, false)
  await closed()
  const nestedAlert = evaluate("embedded.contentWindow.frames[0].alert('Saved');true")
  await shown('alert')
  await submit()
  assert.equal(await nestedAlert, true)
  await closed()
  assert.equal(
    await evaluate(`new Promise(resolve=>{
    embedded.onload=()=>resolve(embedded.contentWindow.confirm===confirm)
    embedded.srcdoc='<label>Reopened</label>'
  })`),
    true,
  )
  await evaluate(`{
    const inner=embedded.contentDocument.createElement('iframe')
    inner.src='/frame-loading'
    embedded.contentDocument.body.append(inner)
    true
  }`)
  const slow = 'embedded.contentWindow.frames[0]'
  let connected = false
  for (let i = 0; i < 60; i++) {
    connected = await page.mainFrame.executeJavaScript(
      slow + '.prompt===prompt && ' + slow + ".document.querySelector('input')!==null",
    )
    if (connected) break
    await delay(30)
  }
  assert.equal(await page.mainFrame.executeJavaScript(slow + '.document.readyState'), 'loading')
  assert.ok(connected, 'Nested frame still lacks a prompt while the script is pending')
  releaseScript()
  const loadingPrompt = await shown('prompt')
  assert.equal(loadingPrompt.message, '작업 이름 변경')
  await capture('browser-loading-frame')
  await answer('accept', loadingPrompt.id, '--text', '새 이름')
  await closed()
  assert.equal(await evaluate(slow + ".document.querySelector('input').value"), '새 이름')
  console.log('A pending script opened the nested prompt during load and received a Korean reply')
  await evaluate("document.querySelectorAll('iframe').forEach(el=>el.remove());true")
  console.log(
    'Loaded same-origin and nested questions used the owning tab, sandbox and custom handlers untouched',
  )
  const first = Object.keys(snap.refs).find((r) => snap.refs[r].name === 'Title')
  const checkbox = Object.keys(snap.refs).find((r) => snap.refs[r].name === 'Published')
  await evaluate("field.addEventListener('input',()=>alert('Please review'),{once:true})")
  const form = JSON.parse(
    await cmd(
      'form',
      p,
      JSON.stringify([
        { target: first, action: { fill: 'New' } },
        { target: checkbox, action: { check: true } },
      ]),
    ),
  )
  assert.deepEqual(
    form.fields.map((row) => row.status),
    ['dialog_pending', 'not_run'],
  )
  await answer('dismiss', (await shown('alert')).id)
  await closed()
  assert.equal(await cmd('is-checked', p, checkbox), 'false')
  await evaluate("field.addEventListener('input',()=>confirm('One more question'),{once:true})")
  const interrupted = JSON.parse(
    await cmd(
      'run',
      p,
      JSON.stringify([
        ['fill', first, 'review'],
        ['check', checkbox],
      ]),
    ),
  )
  assert.equal(interrupted.stopped?.reason, 'dialog_pending', JSON.stringify(interrupted))
  await answer('dismiss', (await shown('confirm')).id)
  await closed()
  assert.equal(await cmd('is-checked', p, checkbox), 'false')
  const loading = JSON.parse(
    await cmd('navigate', p, base + '/during-load', '--wait', '--timeout-ms', '3000'),
  )
  assert.equal(loading.reason, 'dialog', JSON.stringify(loading))
  assert.equal(loading.dialog_pending, true)
  const accept = await answer(
    'accept',
    (await shown('confirm')).id,
    '--receipt',
    '--expect-text',
    'Accepted',
  )
  assert.equal(accept.status, 'outcome_confirmed', JSON.stringify(accept))
  await closed()
  const sequence = evaluate("[prompt('One','default'),prompt('Two','default')]")
  const one = await shown('prompt')
  await answer('accept', one.id)
  let two
  for (let i = 0; i < 30 && !two; i++) {
    two = await status()
    if (!two) await delay(30)
  }
  assert.equal(two.message, 'Two')
  assert.notEqual(one.id, two.id)
  await assert.rejects(answer('dismiss', one.id), /stale/i)
  await answer('accept', two.id, '--text', '')
  assert.deepEqual(await sequence, ['default', ''])
  await closed()
  console.log(
    'Dialog during form, navigation, chained prompts, default text and empty value passed',
  )
  const task = JSON.parse(await cmd('control', p, 'start'))
  const taskFlags = [...pin, '--task', task.task_id]
  const managed = evaluate("confirm('Continue?')")
  const live = await shown('confirm')
  await assert.rejects(answer('accept', live.id), /control/i)
  await cmd(...taskFlags, 'dialog', p, 'accept', live.id)
  assert.equal(await managed, true)
  await closed()
  await cmd(...taskFlags, 'control', p, 'finish')
  console.log('Batch stop, UI reply and Escape, literal alert text and task ownership passed')
  await open(base + '/b')
  await count('.tab', 3)
  assert.equal(await cmd('wait', p, '--url', '/b'), 'true')
  const hidden = evaluate("prompt('Hidden prompt','sample')")
  let pending
  for (let i = 0; i < 60 && !pending; i++) {
    await delay(50)
    pending = await status(...pin)
  }
  assert.equal(pending?.kind, 'prompt')
  await count('dialog', 0)
  assert.equal(await status(), null)
  assert.equal(await cmd('title', p), 'Project B')
  await js(
    'window.flowmux.send(' + JSON.stringify({ op: 'activate', id: snap.page.surface_id }) + ')',
  )
  await shown('prompt')
  await cancel()
  assert.equal(await hidden, null)
  await closed()
  console.log('Hidden page stayed scoped to the opener until reactivated')
  const closing = evaluate("prompt('Closing tab')").catch(() => null)
  await shown('prompt')
  await js('window.flowmux.send(' + JSON.stringify({ op: 'close', id: snap.page.surface_id }) + ')')
  await count('.tab', 2)
  await closed()
  assert.equal(await closing, null)
  assert.equal(await cmd('title', p), 'Project B')
  console.log('Closing a tab with an unanswered dialog released the waiting page')
  const second = win.contentView.children.find(
    (v) => v.webContents?.getURL() === base + '/b',
  ).webContents
  const saveRef = async () =>
    Object.keys(
      JSON.parse(await cmd('find', p, '--dense', '--role', 'button', '--name', 'Save', '--exact'))
        .refs,
    )[0]
  const prior = await saveRef()
  assert.equal(await cmd('text', p, prior), 'Save')
  await second.executeJavaScript("history.pushState({}, '', '/b#settings')")
  await assert.rejects(cmd('text', p, prior), /stale/i)
  console.log('Same-document navigation invalidated the previous CLI reference')
  await second.executeJavaScript(
    "document.querySelector('button').onclick=()=>window.open('/during-load'); true",
  )
  const button = await saveRef()
  const popup = JSON.parse(await cmd('click', p, button, '--receipt'))
  assert.equal(popup.status, 'popup_created', JSON.stringify(popup))
  await count('.tab', 3)
  await shown('confirm')
  await submit()
  await closed()
  assert.equal(await cmd('wait', p, '--text', 'Accepted'), 'true')
  console.log('A popup could ask for confirmation before the child finished loading')
  const child = win.contentView.children.find((v) =>
    v.webContents?.getURL().includes('/during-load'),
  ).webContents
  const granted = child.executeJavaScript('Notification.requestPermission()', true)
  await count('dialog.page-dialog', 1)
  assert.equal(
    await js("document.querySelector('.page-dialog h2').innerText"),
    'Allow notifications?',
  )
  assert.match(
    await js("document.querySelector('.page-dialog p').textContent"),
    /^Top-level page: http:\/\/127\.0\.0\.1:\d+\nRequesting frame origin: http:\/\/127\.0\.0\.1:\d+\n/,
  )
  // GTK offers Deny and Allow, with Deny focused.
  assert.deepEqual(
    await js("Array.from(document.querySelectorAll('.page-dialog button'), b=>b.innerText)"),
    ['Deny', 'Allow'],
  )
  assert.equal(await js('document.activeElement.innerText'), 'Deny')
  await assert.rejects(answer('accept', (await status()).id), /in the app/)
  await submit()
  assert.equal(await granted, 'granted')
  await closed()
  const denied = child.executeJavaScript('Notification.requestPermission()', true)
  await count('dialog.page-dialog', 1)
  await cancel()
  assert.equal(await denied, 'denied')
  await closed()
  console.log('Site permission requests waited for the user and refused CLI approval')
  const abandoned = child.executeJavaScript('Notification.requestPermission()', true)
  await count('dialog.page-dialog', 1)
  const request = await status()
  await child.executeJavaScript("history.pushState({}, '', '#other-page')")
  await closed()
  assert.equal(await abandoned, 'denied')
  await assert.rejects(answer('accept', request.id), /stale/i)
  console.log('Changing the active page revoked its pending permission request')
  // Only a plain write made during a click is granted without asking. The kinds
  // are recorded and refused, so the test never touches the user's clipboard.
  const handler = child.session.setPermissionRequestHandler.current
  const writeKinds = async (page, gesture) => {
    const kinds = []
    page.session.setPermissionRequestHandler((_page, kind, grant) => {
      kinds.push(kind)
      grant(false)
    })
    page.focus()
    const write = "navigator.clipboard.writeText('x').then(()=>'written',e=>e.name)"
    assert.equal(await page.executeJavaScript(write, gesture), 'NotAllowedError')
    page.session.setPermissionRequestHandler(handler)
    return kinds
  }
  assert.deepEqual(await writeKinds(child, true), ['clipboard-sanitized-write'])
  const allowed = await new Promise((resolve) =>
    handler(child, 'clipboard-sanitized-write', resolve, {}),
  )
  assert.equal(allowed, true)
  await count('dialog', 0)
  const read = new Promise((resolve) => handler(child, 'clipboard-read', resolve, {}))
  await count('dialog.page-dialog', 1)
  assert.equal(await js("document.querySelector('.page-dialog h2').innerText"), 'Allow clipboard?')
  await cancel()
  assert.equal(await read, false)
  await closed()
  console.log('Copy buttons write without asking and reading the clipboard still asks')
  await signIn()
  await loadFailure()

  async function signIn() {
    const secret = 'pass-' + process.pid
    const expected = 'Basic ' + Buffer.from('user:' + secret).toString('base64')
    const seen = []
    const server = require('node:http').createServer((req, res) => {
      seen.push(req.headers.authorization)
      const ok = req.headers.authorization === expected
      res.writeHead(ok ? 200 : 401, {
        'Content-Type': 'text/html',
        ...(!ok && { 'WWW-Authenticate': 'Basic realm="<b>Staging</b>"' }),
      })
      res.end('<title>' + (ok ? 'Welcome' : 'Refused') + '</title>')
    })
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
    const site = 'http://127.0.0.1:' + server.address().port
    const events = []
    const send = win.webContents.send
    win.webContents.send = function (...args) {
      events.push(JSON.stringify(args))
      return send.apply(this, args)
    }
    const enter = async (password) => {
      await count('dialog.page-dialog input[type=password]', 1)
      await js(`{
        const { elements } = document.querySelector('.page-dialog form')
        elements.username.value = 'user'
        elements.password.value = ${JSON.stringify(password)}
      }`)
      await submit()
    }
    try {
      await cmd('navigate', p, site)
      await count('dialog.page-dialog input[type=password]', 1)
      assert.equal(await js('document.activeElement.name'), 'username')
      assert.equal(
        await js("document.querySelector('.page-dialog p').textContent"),
        site + ' requires a user name and password.\nIt says: “<b>Staging</b>”',
      )
      await assert.rejects(answer('accept', (await status()).id), /in the app/)
      await capture('browser-sign-in')
      // Cancel shows what the server sends to a visitor who does not sign in.
      await cancel()
      await count('dialog', 0)
      assert.equal(await cmd('wait', p, '--js', "document.title==='Refused'"), 'true')
      await cmd('navigate', p, site + '/again')
      await enter('wrong')
      for (let i = 0; i < 100 && seen.length < 3; i++) await delay(20)
      await enter(secret)
      await count('dialog', 0)
      assert.equal(await cmd('wait', p, '--js', "document.title==='Welcome'"), 'true')
      assert.equal(seen.at(-1), expected)
      assert.ok(!events.some((event) => event.includes(secret)))
      assert.ok(!(await js('document.documentElement.outerHTML')).includes(secret))
    } finally {
      win.webContents.send = send
      server.close()
      server.closeAllConnections()
    }
    console.log('HTTP sign in asked again after a wrong password, and Cancel showed the 401 page')
  }
  async function loadFailure() {
    const page = () => win.contentView.children.find((v) => v.getVisible() && v.webContents)
    const start = (port) =>
      new Promise((resolve) => {
        const server = require('node:http').createServer((req, res) => {
          if (req.url === '/cut') return req.destroy()
          res.writeHead(200, { 'Content-Type': 'text/html' })
          res.end('<title>Dev</title><a href="/next">Next</a><iframe src="/cut"></iframe>')
        })
        server.listen(port, '127.0.0.1', () => resolve(server))
      })
    let server = await start(0)
    const { port } = server.address()
    const site = 'http://127.0.0.1:' + port
    const alert = "document.querySelector('.load-error')?.textContent"
    const stop = () => {
      server.close()
      server.closeAllConnections()
    }
    await cmd('navigate', p, site)
    assert.equal(await cmd('wait', p, '--js', "document.title==='Dev'"), 'true')
    await delay(200)
    // Neither a failed frame nor a superseded load is the page's failure.
    await count('.load-error', 0)
    stop()
    await page().webContents.executeJavaScript("document.querySelector('a').click()")
    await count('.load-error', 1)
    assert.equal(await js(alert), 'Could not open ' + site + '/next · ERR_CONNECTION_REFUSED')
    await capture('browser-load-error')
    await js("document.querySelector('.load-error').dataset.old = 'yes'")
    await cmd('navigate', p, 'http://user:hidden@127.0.0.1:' + port + '/<b>x')
    await delay(300)
    assert.equal(await js(alert), 'Could not open ' + site + '/%3Cb%3Ex · ERR_CONNECTION_REFUSED')
    await count('.load-error b', 0)
    // The address bar reports it once, too.
    await js(`{
      const field = document.querySelector('.web-pane form input')
      field.value = ${JSON.stringify(site + '/typed')}
      field.form.requestSubmit()
    }`)
    await count('.web-pane .warning', 0)
    for (let i = 0; i < 100 && !(await js(alert)).includes('/typed'); i++) await delay(20)
    assert.match(await js(alert), /\/typed · ERR_CONNECTION_REFUSED$/)
    await count('.web-pane .warning', 0)
    server = await start(port)
    await page().webContents.reload()
    await count('.load-error', 0)
    assert.equal(await cmd('title', p), 'Dev')
    // A fresh page that writes on its own, without a click, still has to ask.
    assert.ok(!(await writeKinds(page().webContents, false)).includes('clipboard-sanitized-write'))
    stop()
    console.log('Failed links, addresses and reloads named the address, and a good load cleared it')
  }
}
