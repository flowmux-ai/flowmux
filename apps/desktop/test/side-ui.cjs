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
  const parent = await open('codex')
  await draft('/')
  await count('.mention-menu button', 3)
  await select('ArrowDown')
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
  await draft('/btw 별도 질문')
  await click('Send')
  await count('.queued', 1)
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
  await capture('chat-side')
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
  console.log(
    'Codex queue delivered a side question once to the child, preserving parent history and draft',
  )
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
  await draft('/side 클로드 질문')
  await click('Send')
  await count('.tab', 5)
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
}
