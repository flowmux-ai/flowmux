// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
const assert = require('node:assert/strict')
module.exports = async ({ js, wait, count, capture, click }) => {
  const field = "document.querySelector('.compose textarea')"
  const active = "document.querySelector('.tab.is-active').dataset.surface"
  const draft = async (text) => {
    await js(
      `{const input=${field};input.focus();Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(input,${JSON.stringify(text)});input.dispatchEvent(new Event('input',{bubbles:true}))}`,
    )
    await wait(field + '.value===' + JSON.stringify(text))
  }
  const select = async (key) =>
    js(
      field +
        ".dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,cancelable:true,key:" +
        JSON.stringify(key) +
        '}))',
    )
  const control = (q) => js('window.flowmux.send(' + JSON.stringify(q) + ')')
  async function open(agent) {
    const pane = await js("document.querySelector('[data-pane]').dataset.pane")
    await control({ op: 'surface', pane, kind: 'chat', value: agent })
    await wait(
      "document.querySelector('.chat-settings')?.innerText.includes(" +
        JSON.stringify(agent === 'codex' ? 'Codex' : 'Claude') +
        ')',
    )
    return js(active)
  }
  const stored = (name) =>
    JSON.parse(
      fs.readFileSync(path.join(process.env.FLOWMUX_DESKTOP_PROFILE, name + '.json'), 'utf8'),
    )
  const attach = (mode, count, expected) =>
    require('./chat-image.cjs')(js, wait, mode, count, expected)
  const parent = await open('codex')
  // A long catalog still opens on the current model, with other choices in reach.
  await click('Chat settings')
  await count('dialog [role=menuitemradio][aria-checked=true]', 4)
  assert.deepEqual(
    await js(`Array.from(document.querySelectorAll('dialog [aria-checked=true]'), b => {
      const r = b.getBoundingClientRect()
      const group = b.parentElement.getBoundingClientRect()
      return [b.textContent, group.height <= 240 && r.top >= group.top && r.bottom <= group.bottom &&
        r.bottom <= document.querySelector('dialog').getBoundingClientRect().bottom]
    })`),
    [['GPT Test', true], ['low', true], ['Fast', true], ['Workspace', true]],
  )
  await capture('chat-models')
  await click('Model · GPT Mini')
  await count('dialog', 0)
  await wait("document.querySelector('.chat-settings').innerText.includes('GPT Mini · Workspace')")
  await click('Chat settings')
  await count('dialog [aria-label="Model · GPT Mini"][aria-checked=true]', 1)
  await count('dialog .menu-group', 2)
  await click('Model · GPT Test')
  await count('dialog', 0)
  await wait("document.querySelector('.chat-settings').innerText.includes('GPT Test · low · Fast')")
  async function paste(text) {
    await js(
      '{' +
        'const field=' +
        field +
        ';const data=new DataTransfer();data.setData("text/plain",' +
        JSON.stringify(text) +
        ');field.dispatchEvent(new ClipboardEvent("paste",{clipboardData:data,bubbles:true,cancelable:true}))}',
    )
  }
  await paste('같은 첫 줄\n원문 1')
  await wait(field + ".value.includes('같은 첫 줄')")
  await paste('같은 첫 줄\n원문 2')
  await wait(field + ".value.split('⟦').length===3")
  for (const action of ['copy', 'cut']) {
    const value = await js(
      '(()=>{const f=' +
        field +
        ';f.select(); const data=new DataTransfer();' +
        'f.dispatchEvent(new ClipboardEvent("' +
        action +
        '",{clipboardData:data,bubbles:true,cancelable:true}));return data.getData("text/plain")})()',
    )
    assert.equal(value, '같은 첫 줄\n원문 1같은 첫 줄\n원문 2')
  }
  await wait(field + ".value===''")
  await draft('/')
  await count('.mention-menu button', 6)
  for (let n = 0; n < 4; n++) await select('ArrowDown')
  await wait(
    "document.querySelector('.mention-menu [aria-selected=true]')?.innerText.includes('/side')",
  )
  await capture('chat-commands')
  await select('Enter')
  await wait(field + ".value==='/side '")
  await count('.mention-menu button', 0)
  await select('Enter')
  await wait(
    "document.querySelector('.conversation [role=alert]')?.innerText.includes('Add a question')",
  )
  await count('.question', 0)
  await draft('Parent prompt')
  await click('Send')
  await count('.chat-approval', 1)
  await draft('/bt')
  await count('.mention-menu button', 1)
  await select('Tab')
  await wait(field + ".value==='/btw '")
  await attach('choose')
  await draft('/btw 별도 질문')
  await click('Send')
  await count('.queued', 1)
  const sizes = `['.queued span', '.question', '.compose textarea', '.chat-settings'].map(
    s => parseFloat(getComputedStyle(document.querySelector(s)).fontSize))`
  const scale = (zoom_percent, chat_text_percent) =>
    js('window.flowmux.service(' + JSON.stringify({ op: 'options', options: { zoom_percent, chat_text_percent } }) + ')')
  await scale(75, 125)
  await wait(sizes + '.every(n => n === 20)')
  await js("document.dispatchEvent(new KeyboardEvent('keydown',{key:'=',ctrlKey:true,bubbles:true}))")
  await wait(sizes + '.every(n => n === 22)')
  await js("document.dispatchEvent(new KeyboardEvent('keydown',{key:'0',ctrlKey:true,bubbles:true}))")
  await wait(sizes + '.every(n => n === 20)')
  await scale(100, 100)
  await wait(sizes + '.every(n => n === 16)')
  await count('[aria-label="Steer"]', 0)
  await count('.tab', 2)
  await draft('원본 초안')
  await js(
    "Array.from(document.querySelectorAll('.chat-approval button')).find(b=>b.innerText==='Deny').click()",
  )
  await count('.tab', 3)
  await wait("document.querySelector('.transcript')?.innerText.includes('Independent reply')")
  await count('.reply', 2)
  await count('.question', 2)
  await count('.question img.chat-thumbnail', 1)
  await capture('chat-side')
  await select('ArrowUp')
  await wait(field + ".value==='별도 질문'")
  await wait("document.querySelector('.compose .files img')?.naturalWidth===72")
  await capture('chat-recall-image')
  await select('ArrowDown')
  await wait(field + ".value===''")
  await count('.compose .files button', 0)
  const child = await js(active)
  assert.notEqual(child, parent)
  const parentMessages = stored('chat-history')['test-session']
  assert.deepEqual(
    parentMessages.map((m) => m.body),
    ['Parent prompt', 'Parent response'],
  )
  assert.deepEqual(
    stored('chat-history')['bbbbbbbb-aaaa-4444-8888-dddddddddddd'].map((m) => m.body),
    ['Parent prompt', 'Parent response', '별도 질문', 'Independent reply'],
  )
  await control({ op: 'activate', id: parent })
  await wait(field + ".value==='원본 초안'")
  await count('.queued', 0)
  await count('.reply', 1)
  await require('./chat-menu.cjs')({ js, wait, count, capture, draft })
  console.log(
    'Codex queue delivered a side question once to the child, preserving parent history and draft',
  )
  await draft('/no')
  await count('.mention-menu button', 1)
  await select('Tab')
  await wait(field + ".value==='/notes '")
  for (const [prompt, reply] of [
    ['/notes 오늘', 'Notes checked.'],
    ['/compact', 'Conversation compacted.'],
    ['/review Check tests', 'Reviewed tests.'],
    ['/goal 테스트 확인', 'All tests passed.'],
  ]) {
    await draft(prompt)
    await click('Send')
    await wait(
      "document.querySelector('.transcript')?.innerText.includes(" + JSON.stringify(reply) + ')',
    )
    await count('.chat-spinner', 0)
    assert.equal(await js(active), parent)
  }
  await count('.question', 6)
  await count('.reply', 6)
  await draft('/')
  await count('.mention-menu button', 7)
  assert.ok(
    await js(
      "Array.from(document.querySelectorAll('.suggest-hint')).every(el=>el.scrollWidth<=el.clientWidth+1)",
    ),
  )
  await capture('chat-codex-commands')
  const answers = stored('chat-history')['test-session'].map((m) => m.body)
  assert.deepEqual(answers.slice(-4), [
    '/goal 테스트 확인',
    'Goal · Active · 테스트 확인',
    'Codex continues toward the goal: 테스트 확인',
    'All tests passed.',
  ])
  console.log('Codex skills, compact, review, goal and follow-up persisted in the parent')
  await draft('')
  await attach('drop', 4)
  await attach('paste', 1, 0)
  await wait(
    "document.querySelector('.conversation [role=alert]')?.innerText.includes('at most four')",
  )
  await click('Remove pasted image')
  await select('Backspace')
  await count('.compose .files img', 2)
  await click('Send')
  await wait("document.querySelector('.transcript')?.innerText.includes('Received images only')")
  await count('.question img', 2)
  const question = stored('chat-history')['test-session'].at(-2)
  assert.equal(question.body, '')
  assert.equal(question.files.length, 2)
  assert.ok(question.files.every((id) => /^[a-f0-9]{32}$/.test(id)))
  await capture('chat-image-only')
  console.log('Image-only turns, four-image cap, drag, remove and compact history passed')
  const claude = await open('claude')
  await draft('/side missing')
  await click('Send')
  await wait(
    "document.querySelector('.conversation [role=alert]')?.innerText.includes('this Claude chat')",
  )
  await count('.tab', 4)
  await draft('한글 테스트')
  await click('Send')
  await count('.reply', 1)
  await count('.chat-spinner', 0)
  await draft('/')
  await count('.mention-menu button', 5)
  await capture('chat-agent-commands')
  await draft('/not')
  await count('.mention-menu button', 1)
  await select('Tab')
  await wait(field + ".value==='/team:notes '")
  await select('Escape')
  await count('.mention-menu', 0)
  await attach()
  await click('Chat settings')
  await click('Access · Full Access')
  await draft('/side 클로드 질문')
  await click('Send')
  const confirm = async (text) => {
    const button = `Array.from(document.querySelectorAll('dialog button')).find(b=>b.innerText===${JSON.stringify(text)})`
    await wait('!!' + button)
    await js(button + '.click()')
  }
  await confirm('Allow for this chat')
  await count('.tab', 5)
  await count('.queued', 1)
  await count('.reply', 1)
  await count('.chat-spinner', 0)
  await click('Send now')
  await confirm('Allow once')
  await count('.queued', 0)
  await count('.reply', 2)
  await count('.chat-spinner', 0)
  const source = 'aaaa0000-aaaa-4444-8888-dddddddddddd'
  const session = Object.values(stored('sessions')).find((s) => s.parentId === source)
  assert.ok(session && session.sessionId !== source && session.surface !== claude)
  assert.equal(session.surface, await js(active))
  assert.equal(stored('chat-history')[source].length, 2)
  assert.equal(stored('chat-history')[session.sessionId][2].body, '클로드 질문')
  await draft('/cle')
  await count('.mention-menu button', 1)
  await select('Enter')
  await count('.reply', 0)
  await count('.question', 0)
  assert.equal(stored('chat-history')[session.sessionId].length, 4)
  console.log('Claude catalog, argument hints, fork identity and local clear passed')

  await draft('@codex-' + parent.slice(0, 8))
  await count('.mention-menu button', 1)
  await select('Tab')
  await wait(field + ".value.endsWith(' ')")
  await paste('Task one\nLater message')
  await wait("document.querySelector('.chat-activity')?.innerText.includes('Assign to')")
  await click('Send')
  await wait(field + ".value===''")
  await count('.question', 0)
  await control({ op: 'activate', id: parent })
  await wait("document.querySelector('.transcript')?.innerText.includes('Later response')")
  assert.equal(
    stored('chat-history')['test-session'].at(-2).body,
    '@codex-' + parent.slice(0, 8) + ' Task one\nLater message',
  )
  await paste('기억할 초안\n두 번째 줄')
  await wait(field + ".value.startsWith('⟦')")
  await js(field + '.setSelectionRange(0,0)')
  await select('ArrowUp')
  await wait(field + ".value.includes('Later message')")
  await js(field + '.setSelectionRange(9999,9999)')
  await select('ArrowDown')
  await wait(field + ".value.startsWith('⟦')")
  await js("document.querySelector('.compose .chat-settings').click()")
  await wait(field + ".value==='기억할 초안\\n두 번째 줄'")
  await draft('')
  console.log('Folded pastes, clipboard, draft recall and peer delivery passed')
  const team = require('node:crypto').randomUUID()
  await control({ op: 'launch', workspace: team, team: true })
  await wait(
    "document.querySelector('.workspace.active').dataset.workspace===" + JSON.stringify(team),
  )
  await open('codex')
  const firstTask = '@codex-' + parent.slice(0, 8) + ' Build · Later message'
  const secondTask = '@claude-' + claude.slice(0, 8) + ' Review'
  await draft(firstTask + '\n' + secondTask)
  await click('Send')
  await wait(field + ".value===''")
  await count('.question', 0)
  for (let i = 0; i < 100; i++) {
    const saved = stored('chat-history')
    if (
      saved['test-session'].at(-2)?.body === firstTask &&
      saved[source].at(-2)?.body === secondTask
    )
      break
    await new Promise((resolve) => setTimeout(resolve, 40))
  }
  assert.equal(stored('chat-history')['test-session'].at(-2).body, firstTask)
  assert.equal(stored('chat-history')[source].at(-2).body, secondTask)
  await control({ op: 'closeWorkspace', workspace: team })
  await control({ op: 'activate', id: parent })
  console.log('Team assignments reached only their intended chats')
  await wait(active + '===' + JSON.stringify(parent))
  await js(`{
    const tab = document.querySelector('.focused .tab.is-active')
    const dataTransfer = new DataTransfer()
    tab.dispatchEvent(new DragEvent('dragstart', { bubbles:true, dataTransfer }))
    tab.dispatchEvent(new DragEvent('dragend', { clientX:-90, clientY:82, bubbles:true, dataTransfer }))
  }`)
  await count('.tab', 4)
  await click('Agent sessions')
  const row = "document.querySelector('[data-session-id=test-session]')"
  await wait('!!' + row)
  // Observe the actual activation and window routing, even in hidden test windows.
  const { ipcMain } = require('electron')
  const commands = []
  const record = (_, message) => commands.push(message)
  ipcMain.on('desktop:command', record)
  try {
    await js(row + '.click()')
    await wait("!!document.querySelector('.session-resume:not(:disabled)')")
    assert.ok(!commands.some((m) => m.op === 'activate' && m.id === parent))
    await js("document.querySelector('.session-resume').click()")
    await wait("!document.querySelector('.session-resume:disabled')")
    for (let i = 0; i < 80 && !commands.some((m) => m.op === 'showWindow'); i++)
      await new Promise((resolve) => setTimeout(resolve, 25))
    assert.ok(commands.some((m) => m.op === 'activate' && m.id === parent))
    assert.ok(commands.some((m) => m.op === 'showWindow' && m.workspace))
    assert.equal(stored('sessions')['test-session'].surface, parent)
    assert.equal(await js("document.querySelectorAll('.tab').length"), 4)
    const followUp = { op: 'chat', id: parent, resume: 'test-session', prompt: 'Later message' }
    const before = stored('chat-history')['test-session'].length
    await js('window.flowmux.service(' + JSON.stringify(followUp) + ')')
    for (let i = 0; i < 100; i++) {
      if (stored('chat-history')['test-session'].length > before) break
      await new Promise((resolve) => setTimeout(resolve, 40))
    }
    assert.equal(stored('chat-history')['test-session'].length, before + 2)
    assert.equal(stored('chat-history')['test-session'].at(-1).body, 'Later response')
  } finally {
    ipcMain.off('desktop:command', record)
  }
  console.log('Resume routes to the original detached chat without changing ownership')
}
