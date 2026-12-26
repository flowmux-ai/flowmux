// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
const assert = require('node:assert/strict')

module.exports = async ({ js, wait, click, count, capture, state, wc, post }) => {
  const root = process.env.FLOWMUX_DESKTOP_PROFILE
  const dir = path.join(root, '.codex', 'sessions', '2026', '12', '13')
  fs.mkdirSync(dir, { recursive: true })
  const id = '84f9d26c-2b0b-43c6-a90c-78481026c555'
  const send = (m) => js('window.flowmux.send(' + JSON.stringify(m) + ')')
  const project = path.join(root, '디자인 review')
  for (const [session, cwd, title, answer] of [
    [id, project, '세션을 복원해 주세요', '기존 대화를 복원했습니다.'],
    [
      'b448d8d2-974c-46b9-9f2b-862f66246158',
      path.join(root, 'flowmux'),
      'Review tab layout',
      'Finished layout review',
    ],
  ]) {
    fs.mkdirSync(cwd, { recursive: true })
    const item = (role, text) => ({
      type: 'response_item',
      payload: {
        type: 'message',
        role,
        content: [{ type: role === 'assistant' ? 'output_text' : 'input_text', text }],
      },
    })
    fs.writeFileSync(
      path.join(dir, session + '.jsonl'),
      [
        { type: 'session_meta', payload: { id: session, cwd, source: 'cli' } },
        item('developer', 'PRIVATE TOOL CONTEXT'),
        item('user', title),
        item('assistant', answer),
      ]
        .map((v) => JSON.stringify(v))
        .join('\n') + '\n',
    )
  }
  await click('Agent sessions')
  await count('.session-filters button', 6)
  if (process.env.FLOWMUX_TEST_LONG_LIST) {
    const { app } = require('electron')
    const rss = () =>
      app.getAppMetrics().find((m) => m.pid === wc.getOSProcessId()).memory.workingSetSize
    const before = rss()
    for (let i = 0; i < 1000; i++) {
      const key = '64c9e1e8-8fa5-4d6f-b236-' + String(i).padStart(12, '0')
      const line = { type: 'session_meta', payload: { id: key, cwd: project, source: 'cli' } }
      const msg = {
        type: 'response_item',
        payload: {
          type: 'message',
          role: 'user',
          content: [{ type: 'input_text', text: 'Find archived project ' + i }],
        },
      }
      fs.writeFileSync(
        path.join(dir, key + '.jsonl'),
        JSON.stringify(line) + '\n' + JSON.stringify(msg) + '\n',
      )
    }
    const start = performance.now()
    await click('Codex sessions')
    await wait(
      "document.querySelector('.session-panel [role=status]')?.innerText.includes('1002 sessions')",
    )
    await js(
      'new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve(true))))',
    )
    const mounted = await js("document.querySelectorAll('.session-list [data-session-id]').length")
    console.log(
      '1002 rows, mounted',
      mounted,
      'renderer RSS change KiB',
      rss() - before,
      'list ms',
      Math.round(performance.now() - start),
    )
    assert.ok(mounted > 0 && mounted < 40)
    const target = "document.querySelector('.session-list')"
    await js(`${target}.scrollTop=${target}.scrollHeight`)
    await wait('!!document.querySelector(\'.session-list [data-index="1001"]\')')
    await wait(
      `${target}.lastElementChild?.getBoundingClientRect().bottom<=${target}.getBoundingClientRect().bottom+1`,
    )
    await js(
      `{const el=document.querySelector('.session-panel input[type=search]');Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(el,'000000000123');el.dispatchEvent(new Event('input',{bubbles:true}))}`,
    )
    await count('[data-session-id]', 1)
    await js("document.querySelector('[data-session-id]').click()")
    await wait(
      "document.querySelector('.session-preview').innerText.includes('Find archived project 123')",
    )
    console.log('Offscreen search and preview passed')
    return
  }
  await click('Codex sessions')
  const rows = '[data-session-id]'
  await count(rows, 2)
  const row = 'document.querySelector(\'[data-session-id="' + id + '"]\')'
  const preview = "document.querySelector('.session-preview').innerText"
  const search = (value) =>
    js(
      `{const el=document.querySelector('.session-panel input[type=search]');Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(el,${JSON.stringify(value)});el.dispatchEvent(new Event('input',{bubbles:true}))}`,
    )
  await search('디자인 REVIEW')
  await count(rows, 1)
  await search(id.slice(-8))
  await count(rows, 1)
  await search('')
  await count(rows, 2)
  await js(row + '.click()')
  await wait(preview + ".includes('기존 대화를 복원했습니다.')")
  assert.ok(!(await js(preview)).includes('PRIVATE TOOL CONTEXT'))
  await count('.tab', 1)
  assert.equal(
    await js("document.querySelector('.session-panel input[type=checkbox]').checked"),
    false,
  )
  await capture('sessions')
  // Moving focus keeps the chosen provider's list and the selected row.
  await js("document.querySelector('.session-preview').marked=true;" + row + '.marked=true')
  const pane = state().spaces[0].root
  await send({ op: 'new', pane: pane.id })
  await count('.tab', 2)
  assert.equal(await js(row + ".marked&&document.querySelector('.session-preview').marked"), true)
  assert.equal(await js(row + '.ariaPressed'), 'true')
  assert.ok((await js(preview)).includes('기존 대화를 복원했습니다.'))
  await send({ op: 'close', id: state().spaces[0].root.content.active })
  await count('.tab', 1)
  await click('Claude sessions')
  await count(rows, 0)
  await wait(preview + "===''")
  await click('Codex sessions')
  await count(rows, 2)
  await js(row + '.click()')
  await wait("!document.querySelector('.session-chat').disabled")
  await js("document.querySelector('.session-chat').click()")
  await count('.tab', 2)
  await wait(
    "document.querySelector('.transcript')?.innerText.includes('기존 대화를 복원했습니다.')",
  )
  await count('.question', 1)
  await count('.reply', 1)
  assert.equal(Object.keys(state().pids).length, 1)
  const stored = (name) => JSON.parse(fs.readFileSync(path.join(root, name + '.json'), 'utf8'))
  assert.equal(stored('sessions')[id].cwd, project)
  assert.equal(stored('chat-history')[id].length, 2)
  await wait(row + "?.innerText.includes('Chat')")
  await count(rows, 2)
  await js(row + '.click()')
  await wait(
    "document.querySelector('.session-resume')?.innerText==='Resume chat' && !document.querySelector('.session-resume').disabled",
  )
  await capture('sessions-chat')
  await js(
    "document.querySelector('.session-panel input').dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true}))",
  )
  await count('.session-panel', 0)
  const child = 'b448d8d2-974c-46b9-9f2b-862f66246159'
  const forkFile = path.join(dir, child + '.jsonl')
  const branch = (fields) =>
    fs.writeFileSync(
      forkFile,
      JSON.stringify({
        type: 'session_meta',
        payload: { id: child, source: 'cli', cwd: project, ...fields },
      }) +
        '\n' +
        JSON.stringify({
          type: 'response_item',
          payload: {
            type: 'message',
            role: 'user',
            content: [{ type: 'input_text', text: 'Follow-up' }],
          },
        }) +
        '\n',
    )
  // The nodes move only when the system allows animation, which CI images turn off.
  if (!wc.debugger.isAttached()) wc.debugger.attach('1.3')
  await wc.debugger.sendCommand('Emulation.setEmulatedMedia', {
    features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }],
  })
  branch({ forked_from_id: id })
  await click('Session Flow')
  await count('.flow-canvas line', 1)
  // The open chat and its native history are one session.
  await count('.flow-canvas [data-key]', 2)
  await count('.flow-canvas [data-live=false]', 1)
  await count('.flow-canvas [data-live=true]', 1)
  const graph = "document.querySelector('.flow-canvas')"
  const position = graph + ".querySelector('[data-live]').style.left"
  const settled = graph + ".getAttribute('aria-busy')==='false' && 'settled' in " + graph + '.dataset'
  const near = (value) => 'Math.abs(parseFloat(' + position + ')-' + parseFloat(value) + ')<2'
  await wait(settled)
  const original = await js(position)
  assert.ok(parseFloat(original) > 0, 'Ready graph should be laid out inside the canvas')
  await js(
    graph +
      ".dispatchEvent(new WheelEvent('wheel',{deltaY:-140,clientX:410,clientY:134,bubbles:true,cancelable:true}))",
  )
  await wait(position + '!==' + JSON.stringify(original))
  const zoomed = await js(position)
  await js(
    graph +
      ".dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true}))",
  )
  await count('.flow-strip', 0)
  await click('Session Flow')
  await count('.flow-canvas line', 1)
  await wait(settled)
  await wait(near(zoomed))
  await js('document.querySelector(\'[title="Fit all families"]\').click()')
  await wait(near(original))
  // Real pointer input: a drag moves the node and pulls its family; it opens nothing.
  const centre = (session) =>
    js(`(()=>{const r=document.querySelector('.flow-canvas [data-id="${session}"]').getBoundingClientRect();return{x:Math.round(r.x+r.width/2),y:Math.round(r.y+r.height/2)}})()`)
  const mouse = (type, { x, y }) => wc.sendInputEvent({ type, x, y, button: 'left', clickCount: 1 })
  const from = await centre(child),
    peer = await centre(id)
  const to = { x: from.x + 160, y: from.y + 6 }
  mouse('mouseMove', from)
  mouse('mouseDown', from)
  for (let i = 1; i <= 8; i++) mouse('mouseMove', { x: from.x + 20 * i, y: to.y })
  await wait(`Math.abs(document.querySelector('.flow-canvas [data-id="${child}"]').getBoundingClientRect().x+21-${to.x})<3`)
  await wait(`Math.hypot(document.querySelector('.flow-canvas [data-id="${id}"]').getBoundingClientRect().x+21-${peer.x},document.querySelector('.flow-canvas [data-id="${id}"]').getBoundingClientRect().y+21-${peer.y})>8`)
  mouse('mouseUp', to)
  await wait(settled)
  assert.deepEqual(
    await js(`(()=>{const b=document.querySelector('.flow-canvas [data-id="${child}"]');return[b.matches(':hover'),getComputedStyle(b).backgroundColor,getComputedStyle(b,'::before').backgroundImage.startsWith('url("data:')]})()`),
    [true, 'rgba(0, 0, 0, 0)', true],
  )
  await count('.tab', 2)
  assert.ok(Object.keys(stored('session-positions')).includes('codex:' + child))
  // Stars twinkle only while the window is in use, and stop with it.
  const frames = `(async()=>{const c=document.querySelector('.flow-canvas canvas');const a=c.toDataURL();await new Promise(r=>setTimeout(r,400));return a!==c.toDataURL()})()`
  await js("document.hasFocus=()=>true;window.dispatchEvent(new Event('focus'))")
  assert.equal(await js(frames), true)
  await js("delete document.hasFocus;window.dispatchEvent(new Event('blur'))")
  if (!(await js('document.hasFocus()'))) assert.equal(await js(frames), false)
  await js('document.querySelector(\'[title="Fit all families"]\').click()')
  await capture('sessions-lineage')
  const receipt = path.join(project, 'resume-args.txt')
  async function resumed(session) {
    for (let i = 0; i < 160 && !fs.existsSync(receipt); i++)
      await new Promise((resolve) => setTimeout(resolve, 50))
    assert.equal(fs.readFileSync(receipt, 'utf8').trim(), 'resume ' + session)
  }
  const target = await centre(child)
  mouse('mouseMove', target)
  mouse('mouseDown', target)
  mouse('mouseUp', target)
  await count('.tab', 3)
  // Both sides are open now. Selecting the parent goes to its existing tab.
  await count('.flow-canvas [data-live=true]', 2)
  const opened = await js("document.querySelector('.tab.is-active').dataset.surface")
  // A chat tab can appear before its conversation is known.
  post({ chat: opened, sessionId: 'another-conversation' })
  await count(`.flow-canvas [data-id="${child}"][data-live=false]`, 1)
  post({ chat: opened, sessionId: child })
  await count(`.flow-canvas [data-id="${child}"][data-live=true]`, 1)
  const origin = await centre(id)
  mouse('mouseDown', origin)
  mouse('mouseUp', origin)
  await wait("document.querySelector('.tab.is-active').dataset.surface!==" + JSON.stringify(opened))
  await count('.tab', 3)
  await send({ op: 'activate', id: opened })
  await wait("document.querySelector('.tab.is-active').innerText.includes('Chat')")
  assert.equal(stored('sessions')[child].cwd, project)
  assert.equal(stored('chat-history')[child][0].body, 'Follow-up')
  assert.ok(!fs.existsSync(receipt))
  await js("document.querySelectorAll('[role=tab]')[1].click()")
  await wait("document.querySelector('.tab.is-active').innerText.includes('Chat')")
  await count('.flow-canvas line', 1)
  branch({ parent_id: id })
  await js('document.querySelector(\'[title="Refresh native session history"]\').click()')
  await count('.flow-canvas line', 0)
  await wait("document.querySelector('.flow-heading small').title===''")
  await click('Session Flow')
  const sibling = '4dd51f94-aa6d-47bb-923f-97633166b129'
  fs.writeFileSync(
    path.join(dir, sibling + '.jsonl'),
    fs.readFileSync(forkFile, 'utf8').replace(child, sibling),
  )
  await click('Agent sessions')
  await wait(`!!document.querySelector('.session-list [data-session-id="${sibling}"]')`)
  await js(`document.querySelector('.session-list [data-session-id="${sibling}"]').click()`)
  await wait("!!document.querySelector('.session-resume:not(:disabled)')")
  await js("document.querySelector('.session-resume').click()")
  await resumed(sibling)
  await count('.pane', 1)
  await click('Close Agent sessions')
  branch({ forked_from_id: id })
  await click('Session Flow')
  await count('.flow-canvas line', 1)
  fs.unlinkSync(receipt)
  // A session that is already open is focused, never started again.
  const tabs = await js("document.querySelectorAll('.tab').length")
  await js(`document.querySelector('.flow-canvas [data-id="${child}"]').click()`)
  await wait("document.querySelector('.tab.is-active').innerText.includes('Chat')")
  await count('.tab', tabs)
  assert.ok(!fs.existsSync(receipt))
  await send({ op: 'close', id: await js("document.querySelector('.tab.is-active').dataset.surface") })
  await count('.tab', tabs - 1)
  await js("document.querySelector('[role=tab]').click()")
  await wait("!document.querySelector('.tab.is-active').innerText.includes('Chat')")
  await wait(`document.querySelector('.flow-canvas [data-id="${child}"]')?.dataset.live==='false'`)
  await js(`document.querySelector('.flow-canvas [data-id="${child}"]').click()`)
  await resumed(child)
  await count('.pane', 2)
  await capture('sessions-split')
  await click('Session Flow')
  const gemini = path.join(root, '.gemini', 'tmp', 'project')
  const sessionId = '10000000-1234-4321-a432-234567891234'
  fs.mkdirSync(path.join(gemini, 'chats'), { recursive: true })
  fs.writeFileSync(path.join(gemini, '.project_root'), project + '\n')
  fs.writeFileSync(
    path.join(gemini, 'chats', 'session-2026-10-02T01-38-10000000.jsonl'),
    [
      { sessionId, startTime: '2026-10-02T01:38:53.141Z', kind: 'main' },
      { id: 'q', type: 'user', content: [{ text: 'Gemini 질문' }] },
      { id: 'a', type: 'gemini', content: 'Gemini 답변', thoughts: [{ subject: 'private' }] },
    ]
      .map((r) => JSON.stringify(r))
      .join('\n') + '\n',
  )
  await click('Agent sessions')
  await click('Gemini sessions')
  await wait(`!!document.querySelector('[data-session-id="${sessionId}"]')`)
  await js(`document.querySelector('[data-session-id="${sessionId}"]').click()`)
  await wait("!!document.querySelector('.session-chat:not(:disabled)')")
  await js("document.querySelector('.session-chat').click()")
  await wait(
    "[...document.querySelectorAll('.transcript')].some(t=>t.innerText.includes('Gemini 답변'))",
  )
  assert.equal(stored('sessions')[sessionId].cwd, project)
  assert.deepEqual(
    stored('chat-history')[sessionId].map((m) => m.body),
    ['Gemini 질문', 'Gemini 답변'],
  )
  console.log('Gemini native history opened as a chat without private thoughts')
  console.log(
    'Session Flow and Agent sessions both resumed the selected ID in the original project with a fixture CLI',
  )
  console.log(
    'Closed Codex fork graph restored without treating parent_id or a chat as a live terminal',
  )
  console.log(
    'Session filters, search, isolated preview, cross-project chat, deduplication and Escape passed',
  )
}
