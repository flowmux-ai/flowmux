// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
module.exports = async ({ js, wait, click, count, capture }) => {
  const cline = !!process.env.FLOWMUX_TEST_CLINE
  const provider = cline ? 'cline' : 'claude'
  const read = (name) =>
    fs.readFileSync(path.join(process.env.FLOWMUX_DESKTOP_PROFILE, name), 'utf8')
  const button = async (label) => {
    const el =
      "[...document.querySelectorAll('button')].find(b=>b.innerText.trim()===" +
      JSON.stringify(label) +
      '&&!b.disabled)'
    await wait('!!' + el)
    await js(el + '.click()')
  }
  await click('Add chat')
  await wait("!!document.querySelector('dialog select#provider')")
  await js(
    "{const s=document.querySelector('select#provider');s.value='" +
      provider +
      "';s.dispatchEvent(new Event('change',{bubbles:true}))}",
  )
  if (!cline) {
    await wait("!!document.querySelector('#chat-effort option[value=max]')")
    await js(
      "{const s=document.querySelector('#chat-effort');s.value='max';s.dispatchEvent(new Event('change',{bubbles:true}))}",
    )
  }
  await wait("document.querySelector('dialog button.ok')?.disabled===false")
  if (cline) await count('#chat-model,#chat-access,#chat-effort', 0)
  await button('Start Chat')
  await count('.compose textarea', 1)
  const ask = async (prompt) => {
    await js(
      "{const field=document.querySelector('.compose textarea');Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field," +
        JSON.stringify(prompt) +
        ");field.dispatchEvent(new Event('input',{bubbles:true}))}",
    )
    await click('Send')
  }
  if (process.env.FLOWMUX_TEST_CLINE === 'acp') {
    await count('[aria-label="Attach files"]', 1)
    await require('./chat-image.cjs')(js, wait, 'choose')
    await ask('hi')
    await wait("document.querySelector('.reply')?.innerText.includes(' image')")
    await ask('hi')
    await wait(
      "[...document.querySelectorAll('.reply')].filter(n=>n.innerText.includes('Hello ACP')).length===2",
    )
    console.log('Cline with ACP kept the conversation open for two turns')
    return
  }
  if (cline) {
    await count('[aria-label="Attach files"]', 0)
    await ask('Start fixture')
    await wait(
      "document.querySelector('.transcript')?.innerText.includes('Cline fixture response')",
    )
    await wait("document.querySelector('.chat-time')?.innerText.startsWith('Took')")
    await ask('Resume fixture')
    await wait(
      "[...document.querySelectorAll('.reply')].filter(n=>n.innerText.includes('Cline fixture response')).length===2",
    )
    await count('[aria-label="Rewind to this message"]', 0)
    await capture('cline-resumed')
    console.log('Cline chat streamed and resumed the selected session.')
    return
  }
  await ask('Rewind fixture')
  const rewind = '[aria-label="Rewind to this message"]'
  await count(rewind, 1)
  const history = read('chat-history.json')
  assert.equal(read('rewind-example.txt'), 'edited')
  await click('Rewind to this message')
  await count('dialog .danger', 2)
  await capture('claude-rewind')
  await button('Cancel')
  await count('dialog', 0)
  assert.equal(read('rewind-example.txt'), 'edited')
  await click('Rewind to this message')
  await button('Rewind Messages and Files')
  await wait("document.querySelector('.compose textarea')?.value==='Rewind fixture'")
  assert.equal(read('rewind-example.txt'), 'original')
  await count('.question,.reply', 0)
  assert.equal(read('chat-history.json'), history)
  console.log(
    'Claude rewind cancelled safely, then restored files and draft while keeping the original chat.',
  )
}
