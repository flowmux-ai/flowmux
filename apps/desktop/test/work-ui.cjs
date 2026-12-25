// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
module.exports = async ({ js, wait, click, count, capture, connection }) => {
  const transcript = "document.querySelector('.transcript')"
  const work = "document.querySelector('.chat-work')"
  const images = n => wait(`(() => {
    const images = [...document.querySelectorAll('.chat-media img')]
    return images.length === ${n} && images.every(img => img.naturalWidth && img.offsetHeight)
  })()`)
  const times = () =>
    js("Array.from(document.querySelectorAll('.chat-turn-time'), el => el.innerText)")
  const root = process.env.FLOWMUX_DESKTOP_PROFILE
  const saved = () => fs.readFileSync(path.join(root, 'chat-history.json'), 'utf8')
  async function openCheck() {
    assert.doesNotMatch(await js(transcript + '.innerText'), /^Verify( again)?$/m)
    await js(`{
      const reply = [...document.querySelectorAll('.chat-message.reply')]
        .find(el => el.innerText.includes('The test command failed.'))
      reply.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }))
    }`)
    const action = "[...document.querySelectorAll('dialog.menu [role=menuitem]')].find(b => b.innerText === 'Run check or compare PNGs…')"
    await wait('!!' + action)
    await js(action + '.click()')
    await count('dialog.menu', 0)
  }
  if (process.env.FLOWMUX_TEST_REOPEN) {
    await count('.tab [role=tab]', 3)
    const cli = process.env.FLOWMUX_TEST_CLI
    if (cli && process.platform !== 'win32') {
      const exec = require('node:util').promisify(require('node:child_process').execFile)
      const env = {
        ...process.env,
        FLOWMUX_SOCKET_PATH: path.join(path.dirname(connection.control), 'origin'),
      }
      const read = async (op) => {
        const { stdout } = await exec(cli, ['--json', 'chat', op, '--surface', id], { env })
        return JSON.parse(stdout)
      }
      const id = await js("document.querySelectorAll('.tab')[1].dataset.surface")
      const active = await js("document.querySelector('.tab.is-active').dataset.surface")
      assert.notEqual(active, id)
      const [status, history] = await Promise.all([read('status'), read('read')])
      assert.equal(status.state, 'offline')
      assert.ok(history.turns.length)
      assert.equal(await js("document.querySelector('.tab.is-active').dataset.surface"), active)
      console.log('Read a restored background chat without activating it')
    }
    await js("document.querySelectorAll('.tab [role=tab]')[2].click()")
    await wait(transcript + "?.innerText.includes('한글 응답')")
    await images(1)
    await wait(work + "?.innerText.includes('Tool · Grep')")
    await js(work + ".querySelector('summary').click()")
    await wait(transcript + ".innerText.includes('PowerShell from native history')")
    await capture('chat-restored-claude')
    await js("document.querySelectorAll('.tab [role=tab]')[1].click()")
    await wait(transcript + "?.innerText.includes('The test command failed.')")
    await images(2)
    await count('button[aria-label=Connect]', 1)
    await openCheck()
    await wait("document.querySelector('.agent-detail[open] pre')?.innerText.includes('verify-fixture')")
    await js("document.querySelector('.agent-detail[open]').close()")
    assert.equal((await times()).filter((s) => s.startsWith('Completed · ')).length, 2)
    await wait(transcript + ".innerText.includes('Exit code 1')")
    assert.match(await js(work + '.innerText'), /Missing test from native history/)
    const restored = await js(transcript + '.textContent')
    assert.doesNotMatch(restored, /unrelated|Wait for Stop|Retry connection|npm run watch/)
    assert.equal(restored.match(/Stopped · /g)?.length, 2)
    await capture('chat-restored-codex')
    assert.doesNotMatch(saved(), /native history|unrelated|Exit code/)
    console.log('Reopened Codex and Claude tool history by checkpoint without saving outputs')
    return
  }
  async function open(agent) {
    const pane = await js("document.querySelector('[data-pane]').dataset.pane")
    await js(
      'window.flowmux.send(' +
        JSON.stringify({ op: 'surface', pane, kind: 'chat', value: agent }) +
        ')',
    )
    await wait(
      "document.querySelector('.chat-settings')?.innerText.includes('" +
        (agent === 'codex' ? 'Codex' : 'Claude') +
        "')",
    )
  }
  async function ask(prompt) {
    await js(
      "{const field=document.querySelector('.compose textarea');field.focus();Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field," +
        JSON.stringify(prompt) +
        ");field.dispatchEvent(new Event('input',{bubbles:true}))}",
    )
    await click('Send')
  }
  await open('codex')
  await js("document.querySelector('.compose textarea').focus()")
  await js("document.execCommand('insertText', false, 'draft only')")
  await click('Connect')
  await wait("document.querySelector('.location [role=status]')?.innerText === 'Connected'")
  assert.equal(await js("document.querySelector('.compose textarea').value"), 'draft only')
  await count('.chat-turn', 0)
  // The default tab chord selects a word while typing and switches tabs elsewhere.
  const active = () => js("document.querySelector('.tab.is-active').dataset.surface")
  const chatTab = await active()
  const chord = (keyCode) => {
    const modifiers = [process.platform === 'darwin' ? 'meta' : 'control', 'shift']
    const { webContents } = require('electron').BrowserWindow.getAllWindows()[0]
    for (const type of ['keyDown', 'keyUp']) webContents.sendInputEvent({ type, keyCode, modifiers })
  }
  await js("{const f=document.querySelector('.compose textarea');f.focus();f.setSelectionRange(10,10);f.addEventListener('keydown',e=>{if(e.key==='ArrowLeft')f.dataset.native=!e.defaultPrevented})}")
  chord('Left')
  const selected = "(f=>f?.value.slice(f.selectionStart,f.selectionEnd))(document.querySelector('.compose textarea'))"
  // macOS selects through native key bindings, which synthetic input does not reach.
  await wait("document.querySelector('.compose textarea')?.dataset.native==='true'")
  if (process.platform !== 'darwin') await wait(selected + "==='only'")
  assert.equal(await active(), chatTab)
  await js('document.activeElement.blur()')
  chord('Left')
  await wait("document.querySelector('.tab.is-active').dataset.surface!==" + JSON.stringify(chatTab))
  await js(`document.querySelector('.tab[data-surface="${chatTab}"] [role=tab]').click()`)
  await wait(selected + "!==undefined")
  fs.copyFileSync(require.resolve('../dist/flowmux.png'), path.join(root, 'preview (1).png'))
  fs.writeFileSync(path.join(root, 'plot.png'), require('./local-image.cjs').png)
  const checkState = async (text) => {
    await wait("document.querySelector('.tab.is-active [role=tab]').innerText.includes(" + JSON.stringify(text) + ")")
    await wait("document.querySelector('.workspace.active .ws-agent .path')?.innerText.includes(" + JSON.stringify(text) + ")")
  }
  await ask('Check workspace')
  await wait(work + "?.innerText.includes('Running · Read')")
  await count('.chat-work pre', 1)
  assert.match(await js(work + '.innerText'), /Running · Read · Get-Content/)
  await wait(transcript + ".innerText.includes('Flowmux project')")
  await wait("document.querySelector('.agent-desc')?.innerText.includes('Allow command')")
  await checkState('응답 대기 · Allow command')
  await images(2)
  assert.ok(await js(`[...document.querySelectorAll('.chat-media img')].every(img => {
    const width = img.closest('.reply').offsetWidth
    return width >= img.offsetWidth && width < img.offsetWidth + 32
  })`))
  const { clipboard } = require('electron')
  const writeImage = clipboard.writeImage
  let copied
  try {
    clipboard.writeImage = image => { copied = image.getSize() }
    await js("document.querySelectorAll('.reply [aria-label=\"Copy image\"]')[1].click()")
    for (let i = 0; !copied && i < 100; i++) await new Promise(resolve => setTimeout(resolve, 30))
    assert.deepEqual(copied, { width: 64, height: 64 })
  } finally {
    clipboard.writeImage = writeImage
  }
  await capture('chat-tool-images')
  await js("document.querySelector('.chat-media img').click()")
  await wait("document.querySelector('.chat-preview img')?.naturalWidth > 0")
  await js("document.querySelector('.chat-preview').close()")
  await count('.chat-preview', 0)
  fs.unlinkSync(path.join(root, 'plot.png'))
  assert.doesNotMatch(await js(transcript + '.textContent'), /incorrect turn/)
  await ask('Rewind example')
  await count('.queued', 1)
  await js(
    "Array.from(document.querySelectorAll('.chat-approval button')).find(b=>b.innerText==='Deny').click()",
  )
  await wait(transcript + ".innerText.includes('Exit code 1')")
  await wait(transcript + ".innerText.includes('The test command failed.')")
  await wait(transcript + ".innerText.includes('Second response')")
  await count('[aria-label="Stop"]', 0)
  await wait("document.querySelector('.agent-desc')?.innerText.includes('Second response')")
  await checkState('응답 완료 · Second response')
  const completed = await times()
  assert.equal(completed.length, 2)
  await wait("document.querySelector('.chat-changes')?.innerText.includes('README.md')")
  await count('.chat-changes .undo-edit:disabled', 1)
  const dialog = require('electron').dialog
  const original = dialog.showMessageBox
  const edit = path.join(root, 'edit.txt')
  fs.writeFileSync(edit, 'after\n')
  dialog.showMessageBox = async (_, opts) => ({ response: Number(opts.detail === edit) })
  const undo = "document.querySelectorAll('.undo-edit')[1]"
  try {
    await js(undo + '.click()')
    await wait(undo + "?.innerText === 'Undone'")
    assert.equal(fs.readFileSync(edit, 'utf8'), 'before\n')
  } finally {
    dialog.showMessageBox = original
  }
  await js("document.querySelector('.tab [role=tab]').click()")
  await count('.transcript', 0)
  await js("document.querySelectorAll('.tab [role=tab]')[1].click()")
  await count('.undo-edit', 2)
  assert.equal(await js(undo + '.innerText'), 'Undone')
  await count('.undo-edit:disabled', 2)
  const chooser = dialog.showOpenDialog
  const image = path.join(root, 'verify.png')
  fs.writeFileSync(image, require('./local-image.cjs').png)
  dialog.showMessageBox = async (_, opts) => ({ response: Number(opts.detail.includes('echo verify-fixture')) })
  dialog.showOpenDialog = async () => ({ filePaths: [image] })
  try {
    await openCheck()
    const verify = "document.querySelector('.agent-detail[open]')"
    await wait(verify + "?.innerText.includes('Compare PNGs')")
    await js(verify + ".querySelectorAll('button')[1].click()")
    await wait(verify + "?.innerText.includes('0 changed pixels')")
    await js(verify + ".querySelector('summary').click()")
    await wait(verify + "?.querySelector('img')?.naturalWidth===64")
    await js(`{ const input=${verify}.querySelector('input')
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,'echo verify-fixture')
      input.dispatchEvent(new Event('input',{bubbles:true})) }`)
    await js(verify + ".querySelector('button').click()")
    await wait(verify + "?.innerText.includes('verify-fixture')")
    await wait(verify + "?.innerText.includes('Saved in this chat')")
    await js(verify + ".close()")
    await count('dialog.agent-detail', 0)
  } finally {
    dialog.showMessageBox = original
    dialog.showOpenDialog = chooser
  }
  await js("document.querySelector('button.chat-turn-time').click()")
  await wait("document.querySelector('.chat-work').offsetHeight === 0")
  await js("document.querySelector('.turn-logs summary').click()")
  await wait("document.querySelector('.turn-logs').innerText.includes('Exit code 1')")
  await js("document.querySelector('.turn-logs summary').click(); document.querySelector('button.chat-turn-time').click()")
  await wait("document.querySelector('.chat-work').offsetHeight > 0")
  await js("Array.from(document.querySelectorAll('.chat-changes button')).find(b=>b.textContent==='Quote diff').click()")
  await wait("document.querySelector('.compose textarea').value.includes('Getting started')")
  await js("{const f=document.querySelector('.compose textarea');Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(f,''); f.dispatchEvent(new Event('input',{bubbles:true}))}")
  for (const label of completed) assert.match(label, /^Completed · \d+s$/)
  await click('Notifications')
  await count('.notice-list', 1)
  assert.deepEqual(
    await js("Array.from(document.querySelectorAll('.notice-list b'), b => b.innerText)"),
    ['Completed', 'Input request'],
  )
  await count('.notice-icon[aria-label=Codex] .blossom', 2)
  assert.equal(await js("document.querySelector('.notice-open strong').innerText"), 'Codex ready')
  assert.equal(await js("document.querySelector('.notice-body').innerText"), 'Rewind example')
  await capture('chat-notifications')
  await js("document.querySelector('.notice-list .tool').click()")
  await count('.notice-list .notice-open', 1)
  assert.equal(await js("document.querySelector('.notice-list b').innerText"), 'Input request')
  await js('document.querySelector(".inbox").closest("dialog").dispatchEvent(new Event("cancel",{cancelable:true}))')
  await count('.inbox', 0)
  assert.match(await js(work + '.innerText'), /1 read · 1 command · 1 file change · 1 failed/)
  assert.match(await js(work + '.innerText'), /Failed · Command · npm test/)
  await count('.chat-work script', 0)
  await count('.chat-work .chat-work', 3)
  await js(
    "document.querySelectorAll('.chat-work .chat-work summary').forEach((s,i)=>{if(i<2)s.click()})",
  )
  await wait(transcript + ".innerText.includes('Getting started')")
  await capture('chat-work')
  await count('.chat-work .chat-diff', 1)
  const colors = () => js(`['.diff-header', '.diff-hunk', '.del', '.add'].map(selector =>
    getComputedStyle(document.querySelector('.chat-diff ' + selector)).backgroundColor)`)
  const dark = await colors()
  assert.equal(new Set(dark).size, 4)
  await js("window.flowmux.service({op:'options',options:{theme:'light'}})")
  await wait("document.documentElement.classList.contains('light')")
  await capture('chat-work-light')
  const light = await colors()
  assert.equal(new Set(light).size, 4)
  assert.notDeepEqual(light, dark)
  await js("window.flowmux.service({op:'options',options:{theme:null}})")
  assert.equal(
    await js(`(() => {
      const selection = window.getSelection()
      selection.selectAllChildren(document.querySelector('.chat-diff'))
      const text = selection.toString()
      selection.removeAllRanges()
      return text
    })()`),
    'README.md\n--- a/README.md\n+++ b/README.md\n@@ -1,2 +1,2 @@\n # Flowmux\n- Setup\n+ Getting started',
  )
  await js(work + ".querySelector('summary').click()")
  await wait('!' + work + '.open')
  await count('.chat-work pre', 0)
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'f',ctrlKey:true,bubbles:true}))",
  )
  await count('.chat-find input', 1)
  await js(
    "{const field=document.querySelector('.chat-find input');Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,'Getting started');field.dispatchEvent(new Event('input',{bubbles:true}))}",
  )
  await wait("document.querySelector('.transcript .match')?.innerText.includes('Getting started')")
  await click('Close search')
  await ask('Wait for Stop')
  await wait(transcript + ".innerText.includes('Running · Command · npm run watch')")
  await wait(transcript + ".innerText.includes('Checking the build')")
  await wait(transcript + ".innerText.includes('→ Check files')")
  await wait(
    "document.querySelector('.chat-turn:last-child .chat-turn-time')?.innerText.startsWith('Waiting for approval · ')",
  )
  assert.deepEqual((await times()).slice(0, -1), completed)
  assert.doesNotMatch(await js(transcript + '.textContent'), /hidden content/)
  await click('AgentOffice')
  const bubble = "document.querySelector('.office-bubble[data-status=blocked]')"
  await wait(bubble + "?.innerText.includes('Check files')")
  assert.match(await js(bubble + '.innerText'), /Allow command/)
  assert.doesNotMatch(await js(bubble + '.innerText'), /Wait for Stop|Checking the build|hidden content/)
  await click('Back to workspace')
  await click('Stop')
  await wait(transcript + ".innerText.includes('Stopped · Command · npm run watch')")
  assert.deepEqual((await times()).slice(0, -1), completed)
  assert.match((await times()).at(-1), /^Stopped · \d+s$/)
  await ask('Retry connection')
  await wait("document.querySelector('.location [role=status]')?.innerText === 'Reconnecting…'")
  await wait("document.querySelector('.chat-limit')?.innerText.includes('network or proxy')")
  await checkState('재연결 중')
  await wait("document.querySelector('.agent-desc')?.innerText.startsWith('재연결 중')")
  await click('Agents bar')
  await count('.agents-bar [data-state=reconnecting]', 1)
  await capture('chat-reconnecting')
  await click('Stop')
  await wait("document.querySelector('.agent-desc')?.innerText.startsWith('유휴')")
  await checkState('유휴')
  await count('.chat-limit', 0)
  await click('Agents bar')
  await open('claude')
  await ask('Run in the background')
  await wait(transcript + ".innerText.includes('Build started')")
  assert.match(await js(transcript + '.innerText'), /Starting the build\./)
  await wait("document.querySelector('.location [role=status]')?.innerText === 'Background work'")
  await count('[aria-label="Stop"]', 0)
  // The conversation goes on, and Stop ends the turn but not the command.
  await ask('Hold this turn')
  await wait(transcript + ".innerText.includes('Half an answer')")
  await ask('/clear')
  await ask('Summarize files')
  await count('.queued', 2)
  await click('Stop')
  await count('[aria-label="Stop"]', 0)
  await wait("document.querySelector('.chat-queue small')?.innerText === '2 queued · Paused'")
  assert.match(await js(transcript + '.innerText'), /Half an answer/)
  await wait("document.querySelector('.location [role=status]')?.innerText === 'Background work'")
  await capture('chat-background')
  // A queued /clear starts over, and the rest of the queue goes on in the new conversation.
  await click('Send now')
  await count('.queued', 0)
  await wait('!' + transcript + "?.innerText.includes('Build started')")
  await count('.chat-message.question', 1)
  // Live tool details close when the turn finishes. Expand the settled rows.
  await wait(transcript + ".innerText.includes('한글 응답')")
  await images(1)
  await count('[aria-label="Stop"]', 0)
  await wait(work + "?.innerText.includes('Agent · Inspect files · 1 read')")
  await js(work + ".querySelector('summary').click()")
  await count('.chat-work .chat-work', 1)
  await js(work + ".querySelector(':scope > .chat-work > summary').click()")
  await wait(transcript + ".innerText.includes('PowerShell')")
  assert.doesNotMatch(await js(transcript + '.textContent'), /binary-data|nested message|Running ·/)
  await capture('chat-work-agent')
  // The answer can show before its turn is saved; the reopen below needs both
  // conversations in the saved history.
  const savedProviders = () => {
    try {
      const sessions = JSON.parse(fs.readFileSync(path.join(root, 'sessions.json'), 'utf8'))
      return Object.keys(JSON.parse(saved())).map((id) => sessions[id]?.provider)
    } catch {
      return []
    }
  }
  for (let i = 0; !savedProviders().includes('claude'); i++) {
    if (i === 200) throw Error('The Claude turn was not saved: ' + savedProviders())
    await new Promise((resolve) => setTimeout(resolve, 50))
  }
  // Claude Code exits after each answer, but its chat can still be kept.
  const claudeTab = await js("document.querySelector('.tab.is-active').dataset.surface")
  await js(`document.querySelector('.tab.is-active [aria-label="Close tab"]').click()`)
  await wait("document.querySelector('dialog h2')?.innerText === 'Close chat tab?'")
  await count('dialog .keep', 1)
  assert.equal(await js("document.querySelector('dialog .danger').innerText"), 'Close')
  assert.doesNotMatch(await js("document.querySelector('dialog').innerText"), /stops the agent/)
  await js("document.querySelector('dialog .keep').click()")
  await wait(`!document.querySelector('.tab[data-surface="${claudeTab}"]')`)
  await js(
    "[...document.querySelectorAll('.agent-entry')].find((b) => b.innerText.includes('Background')).click()",
  )
  await wait(`document.querySelector('.tab.is-active')?.dataset.surface === '${claudeTab}'`)
  await wait(transcript + "?.innerText.includes('한글 응답')")
  const history = saved()
  assert.match(history, /README.md updated/)
  assert.equal(history.match(/flowmux-image:/g)?.length, 3)
  assert.doesNotMatch(history, /iVBORw0KGgo|binary-data|plot\.png/)
  assert.doesNotMatch(history, /PowerShell|Getting started|Flowmux project|<script>|npm run watch/)
  const sessions = JSON.parse(fs.readFileSync(path.join(root, 'sessions.json'), 'utf8'))
  // Each chat keeps its last turn's settings for the next launch, as GTK's
  // save_settings does, and never the access confirmation.
  for (const sessionId of Object.keys(JSON.parse(history)))
    assert.deepEqual(Object.keys(sessions[sessionId].settings).sort(), [
      'access',
      'effort',
      'model',
      'speed',
    ])
  const write = (dir, name, records) => {
    fs.mkdirSync(dir, { recursive: true })
    fs.writeFileSync(
      path.join(dir, name + '.jsonl'),
      records.map((r) => JSON.stringify(r)).join('\n') + '\n',
    )
  }
  for (const [sessionId, rows] of Object.entries(JSON.parse(history))) {
    const { cwd, provider } = sessions[sessionId]
    const checkpoint = rows[0].checkpoint
    assert.ok(checkpoint)
    if (provider === 'codex') {
      const completed = (turn_id, output) => ({
        type: 'event_msg',
        payload: {
          type: 'item_completed',
          turn_id,
          thread_id: sessionId,
          item: {
            type: 'CommandExecution',
            id: 'test',
            command: ['npm', 'test'],
            status: 'failed',
            exit_code: 1,
            aggregated_output: output,
          },
        },
      })
      write(
        path.join(root, '.codex', 'sessions', '2026', '12', '13'),
        'rollout-2026-12-13-' + sessionId,
        [
          { type: 'session_meta', payload: { id: sessionId, cwd, source: 'cli' } },
          completed(checkpoint, 'Missing test from native history'),
          completed('unrelated', 'unrelated output'),
        ],
      )
    } else {
      const use = require('node:crypto').randomUUID(),
        result = require('node:crypto').randomUUID()
      const step = (type, uuid, parentUuid, part) => ({
        type,
        uuid,
        parentUuid,
        cwd,
        sessionId,
        message: { content: [part] },
      })
      write(path.join(root, '.claude', 'projects', cwd.replace(/[^a-zA-Z0-9]/g, '-')), sessionId, [
        step('assistant', use, null, {
          type: 'tool_use',
          name: 'Grep',
          id: 'grep',
          input: { pattern: 'shell' },
        }),
        step('user', result, use, {
          type: 'tool_result',
          tool_use_id: 'grep',
          content: 'PowerShell from native history',
        }),
        step('assistant', checkpoint, result, { type: 'text', text: '한글 응답' }),
      ])
    }
  }
  console.log(
    'Codex tool output, approval, grouping, failed commands, stop, Claude agent and transient details passed',
  )
}
