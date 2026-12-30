// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')
const assert = require('node:assert/strict')
module.exports = async (win, paths, post, state) => {
  const profile = process.env.FLOWMUX_DESKTOP_PROFILE
  const proof = path.join(profile, 'armed')
  const js = (code) => win.webContents.executeJavaScript(code)
  const windows = process.platform === 'win32'
  async function wait(fn) {
    for (let i = 0; i < 240; i++) {
      if (await fn()) return
      await delay(60)
    }
    throw Error('Timed out: ' + fn + ' ' + (await js('document.body.innerText.slice(0,500)')))
  }
  if (process.env.FLOWMUX_TEST_CHAT_RECOVERY) {
    const field = "document.querySelector('.compose textarea')"
    const send = (q) => js('window.flowmux.send(' + JSON.stringify(q) + ')')
    const url = process.env.FLOWMUX_TEST_RECONNECT_PAGE
    const page = (address) =>
      win.contentView.children.find(
        (v) => v.webContents?.getURL() === address && v.webContents.getTitle() === 'Recovery page',
      )?.webContents
    const recovery = path.join(profile, 'chat-recovery.json')
    if (process.env.FLOWMUX_TEST_RECONNECT === 'start') {
      await wait(() => js('!!document.querySelector(".xterm")'))
      const space = state().spaces[0]
      const pid = state().pids[space.root.content.active]
      await send({ op: 'surface', pane: space.focus, kind: 'chat',
        value: process.env.FLOWMUX_TEST_SWITCH ? 'claude' : 'codex' })
      await wait(() => js('!!' + field))
      const type = async (value) => {
        await js(
          '{' +
            'const f=' +
            field +
            ';Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,"value").set.call(f,' +
            JSON.stringify(value) +
            ');f.dispatchEvent(new Event("input",{bubbles:true}))}',
        )
        await wait(() => js(field + '.value===' + JSON.stringify(value)))
      }
      const submit = () => js("document.querySelector('.compose .ok').click()")
      const attach = (n) =>
        require('./chat-image.cjs')(js, (code) => wait(() => js(code)), 'paste', n)
      const switchAgent = () => js('document.querySelector(\'[aria-label="Switch agent"]\').click()')
      if (process.env.FLOWMUX_TEST_SWITCH) {
        await type('Design')
        await submit()
        await wait(() => js("document.querySelector('.chat-time')?.innerText.startsWith('Took')"))
        await switchAgent()
      } else if (process.env.FLOWMUX_TEST_CHAT_HOST) {
        await type('Later message')
        await submit()
        await wait(() => js("document.querySelector('.chat-context')?.innerText==='20%'"))
        await wait(() => js("!document.querySelector('.chat-spinner')"))
      }
      await attach(1)
      await type('Parent prompt')
      await submit()
      await wait(() => js('!!document.querySelector(".chat-approval")'))
      if (process.env.FLOWMUX_TEST_SWITCH) await switchAgent()
      await type('Queued once')
      await submit()
      await attach(2)
      await submit()
      await attach(1)
      await type('미전송 초안')
      await wait(
        () => fs.existsSync(recovery) && fs.readFileSync(recovery, 'utf8').includes('미전송 초안'),
      )
      const chat = state().spaces[0].root.content.active
      const address = url + '?private=1#secret'
      await send({ op: 'surface', pane: space.focus, kind: 'browser', value: address })
      await wait(() => page(address))
      await page(address).session.cookies.flushStore()
      const layout = () => fs.readFileSync(path.join(profile, 'layout.json'), 'utf8')
      await wait(() => layout().includes(url))
      assert.doesNotMatch(layout(), /private=1|#secret/)
      fs.writeFileSync(proof, JSON.stringify({ pid, chat }))
      if (process.env.FLOWMUX_TEST_CHAT_RECOVERY === 'renderer')
        return { quit: () => win.webContents.forcefullyCrashRenderer() }
      return new Promise(() => {})
    }
    const { chat, pid } = JSON.parse(fs.readFileSync(proof, 'utf8'))
    await wait(() => page(url))
    assert.equal(await page(url).executeJavaScript('document.body.textContent'), 'member')
    if (!process.env.FLOWMUX_TEST_HOST_LOSS) assert.ok(Object.values(state().pids).includes(pid))
    await send({ op: 'activate', id: chat })
    await wait(() => js(field + "?.value==='미전송 초안'"))
    await wait(() => js("!!document.querySelector('.queued')"))
    if (process.env.FLOWMUX_TEST_CHAT_HOST) {
      await wait(() => js("!!document.querySelector('.chat-approval')"))
      assert.equal(await js("document.querySelectorAll('.queued').length"), 2)
      if (process.env.FLOWMUX_TEST_SWITCH) {
        assert.match(await js("document.querySelector('.queued').innerText"), /Claude Code.*Queued once/)
        assert.equal(await js("document.querySelectorAll('.switch-marker').length"), 1)
        await js("Array.from(document.querySelectorAll('.chat-approval button')).find(b=>b.innerText==='Deny').click()")
        await wait(() => js("document.querySelector('.chat-time')?.innerText.startsWith('Took')"))
        assert.equal(await js("document.querySelectorAll('.question').length"), 2)
        assert.equal(fs.readFileSync(path.join(profile, 'deliveries.jsonl'), 'utf8').trim().split('\n').length, 2)
        assert.equal(await js(field + '.value'), '미전송 초안')
        console.log('Reattached an in-progress switch with its approval, draft and queued recipients')
        return
      }
      assert.deepEqual(
        await js("Array.from(document.querySelectorAll('.question'), q=>q.innerText.split('\\n')[0])"),
        ['Later message', 'Parent prompt'],
      )
      assert.equal(await js("document.querySelector('.chat-context')?.innerText"), '20%')
      assert.match(await js("document.querySelector('.chat-context').title"), /41k in · 43 out/)
      await js("window.flowmux.service(" + JSON.stringify({ op: 'stopChat', id: chat }) + ")")
      await wait(() => js("!document.querySelector('.chat-approval')"))
      console.log('Reattached a pending chat and stopped it without replaying input')
      return
    }
    assert.equal(await js("document.querySelectorAll('.queued').length"), 3)
    if (process.env.FLOWMUX_TEST_SWITCH) {
      await wait(() => state().spaces[0].root.content.surfaces.find(t => t.id === chat)?.kind.agent === 'claude')
      await wait(() => js("document.querySelector('.transcript')?.innerText.includes('한글 응답')"))
      await wait(() => js("document.querySelector('.switch-preview')?.innerText.includes('Codex')"))
      assert.equal(await js("document.querySelectorAll('.question').length"), 1)
      assert.match(await js("document.querySelector('.queued').innerText"), /Codex.*Parent prompt/)
      assert.equal(fs.readFileSync(path.join(profile, 'deliveries.jsonl'), 'utf8').trim().split('\n').length, 2)
      console.log('Recovered the previous chat after the switch process was lost, without replay')
      return
    }
    await wait(() => js("document.querySelector('.compose .files img')?.naturalWidth>0"))
    assert.deepEqual(
      await js(
        "Array.from(document.querySelectorAll('.queued button[title]'), b=>b.title).filter(t=>t!=='Dismiss recovered message')",
      ),
      ['Parent prompt', 'Queued once', '2 images'],
    )
    await js("document.querySelector('.queued button').click()")
    await wait(() => js(field + ".value==='미전송 초안\\n\\nParent prompt'"))
    await wait(() => js("document.querySelectorAll('.compose .files img').length===2"))
    assert.equal(
      await js("document.querySelectorAll('.question,.chat-approval,.chat-spinner').length"),
      0,
    )
    await js("document.querySelectorAll('.queued button')[2].click()")
    await wait(() => js("document.querySelectorAll('.compose .files img').length===4"))
    const image = JSON.parse(fs.readFileSync(recovery, 'utf8'))[chat].draftFiles[0]
    await send({ op: 'surface', pane: state().spaces[0].focus, kind: 'chat', value: 'claude' })
    await wait(() => js(field + "?.value===''"))
    const other = state().spaces[0].root.content.active
    assert.notEqual(chat, other)
    const foreign = { op: 'imageThumbnail', id: other, image }
    await assert.rejects(
      js('window.flowmux.service(' + JSON.stringify(foreign) + ')'),
      /unavailable/,
    )
    await js("window.flowmux.service({op:'options', options:{persist_browser_session:false}})")
    const guest = url + '/guest'
    await send({ op: 'surface', pane: state().spaces[0].focus, kind: 'browser', value: guest })
    await wait(() => page(guest))
    assert.equal(await page(guest).executeJavaScript('document.body.textContent'), 'guest')
    console.log('Restored the persisted browser login and isolated the new private tab')
    console.log(
      'Recovered the draft, interrupted prompt, image-only turn and queue without resubmitting',
    )
    return
  }
  await wait(() => js('!!document.querySelector(".xterm")'))
  const id = state().spaces[0].root.content.active
  const pid = state().pids[id]
  const send = (data) =>
    js('window.flowmux.send(' + JSON.stringify({ op: 'input', data: data + '\r', id }) + ')')
  await delay(600)
  if (process.env.FLOWMUX_TEST_RECONNECT === 'start') {
    if (process.env.FLOWMUX_TEST_HOST_LOSS) {
      await wait(() => fs.existsSync(path.join(profile, 'layout.json')))
      fs.writeFileSync(proof, JSON.stringify({ id, pid }))
      return new Promise(() => {})
    }
    const cli =
      process.env.FLOWMUX_TEST_CLI || (windows && path.resolve(__dirname, '../bin/cli/flowmux.exe'))
    const tree = cli
      ? windows
        ? "& $env:FLOWMUX_BUNDLED_CLI_PATH --json identify | Out-File -Encoding utf8 identity.json;" +
          "& '" +
          cli.replaceAll("'", "''") +
          "' --json tree | Out-File -Encoding utf8 offline.json;"
        : "'" + cli.replaceAll("'", "'\\''") + "' --json tree >offline.json;"
      : ''
    await send(
      windows
        ? "$global:proof='Flow'+'Continued';New-Item ready -ItemType File | Out-Null;while(!(Test-Path go)){Start-Sleep -Milliseconds 50};" +
            tree +
            (process.env.FLOWMUX_TEST_CUT_TAIL
              ? "[Console]::Write((('older output 한글 ' + ('0123456789' * 4) + [Environment]::NewLine) * 24000));" +
                "[Console]::Write(([char]27 + ']9;NoReplayNotice' + [char]7));"
              : '') +
            "Write-Host ($proof+'After') -ForegroundColor Green;New-Item done -ItemType File | Out-Null"
        : "proof=Flow'Continued';touch ready;while [ ! -f go ];do sleep .05;done;" +
            tree +
            (process.env.FLOWMUX_TEST_CUT_TAIL
              ? "yes 'older terminal output' | head -n 54000;printf '\\033]9;NoReplayNotice\\007';"
              : '') +
            'printf \'\\033[32m%sAfter\\033[0m\\n\' "$proof";touch done',
    )
    await wait(() => fs.existsSync(path.join(profile, 'ready')))
    fs.writeFileSync(proof, JSON.stringify({ id, pid }))
    return new Promise(() => {})
  }
  const previous = JSON.parse(fs.readFileSync(proof))
  if (process.env.FLOWMUX_TEST_HOST_LOSS) {
    assert.equal(id, previous.id)
    assert.ok(pid && pid !== previous.pid)
    await wait(() => js("document.body.innerText.includes('Previous terminal host stopped')"))
    console.log('Restored layout with a fresh shell and host loss warning')
    return
  }
  assert.deepEqual({ id, pid }, previous)
  if (process.env.FLOWMUX_TEST_CUT_TAIL) {
    await wait(() => js("document.body.innerText.includes('Earlier terminal output was trimmed')"))
    assert.ok(await js("!document.body.innerText.includes('NoReplayNotice')"))
  }
  await send(
    windows
      ? "Write-Host ($proof+'Live') -ForegroundColor Cyan"
      : 'printf \'\\033[36m%sLive\\033[0m\\n\' "$proof"',
  )
  await delay(800)
  if (process.env.FLOWMUX_CAPTURE) {
    await win.webContents.capturePage(undefined, { stayHidden: true, stayAwake: true })
    win.webContents.invalidate()
    await delay(500)
    const page = await win.webContents.capturePage(undefined, { stayHidden: true, stayAwake: true })
    fs.writeFileSync(path.join(profile, 'recovered.png'), page.toPNG())
  }
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'f',ctrlKey:true,altKey:true,shiftKey:true,bubbles:true}))",
  )
  await wait(() => js("!!document.querySelector('dialog.output input')"))
  await js(`{
    const field=document.querySelector('dialog.output input')
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,'FlowContinued')
    field.dispatchEvent(new Event('input',{bubbles:true}))
  }`)
  const markers =
    windows || process.env.FLOWMUX_TEST_CLI ? ['After', 'FromCLI', 'Live'] : ['After', 'Live']
  const receipts = path.join(profile, 'receipts')
  if (fs.existsSync(receipts)) {
    const nonces = fs.readFileSync(receipts, 'utf8').trim().split(/\r?\n/)
    assert.equal(new Set(nonces).size, nonces.length)
    markers.push(...nonces)
  }
  await wait(() =>
    js(
      JSON.stringify(markers) +
        " .every(t=>document.querySelector('dialog.output').innerText.includes('FlowContinued'+t))",
    ),
  )
  assert.equal(paths.size, 1)
  console.log('Recovered shell', pid, 'with offline output and live variable')
}
