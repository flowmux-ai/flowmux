// SPDX-License-Identifier: GPL-3.0-or-later
// Chat mode with ACP agents, through the isolated ACP fixture.
const assert = require('node:assert/strict')
module.exports = async ({ js, wait, click, count, capture }) => {
  const button = async (text) => {
    const q = `[...document.querySelectorAll('button')].find(b=>b.innerText.trim()===${JSON.stringify(text)}&&!b.disabled)`
    await wait(q + '!=null')
    await js(q + '.click()')
  }
  const compose = (text) =>
    js(`{
      const field=document.querySelector('.compose textarea')
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,${JSON.stringify(text)})
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
  for (const [provider, label] of [
    ['gemini', 'Gemini'],
    ['agy', 'Antigravity'],
    ['opencode', 'OpenCode'],
  ]) {
    const before = await js("document.querySelectorAll('.tab').length")
    await click('Add chat')
    await wait("!!document.querySelector('dialog select#provider')")
    assert.ok(
      await js(
        `!![...document.querySelectorAll('select#provider option')].find(o=>o.value===${JSON.stringify(provider)})`,
      ),
    )
    await js(
      `{const s=document.querySelector('select#provider');s.value=${JSON.stringify(provider)};s.dispatchEvent(new Event('change',{bubbles:true}))}`,
    )
    await button('Open')
    await wait("document.querySelectorAll('.tab').length===" + (before + 1))
    await wait("!!document.querySelector('.compose textarea')")
    await compose('permission')
    await button('Send')
    await count('.chat-approval', 1)
    await wait("document.querySelector('.chat-approval')?.innerText.includes('a.txt')")
    if (provider === 'gemini') await capture('acp-approval')
    await button('Allow once')
    await wait("document.querySelector('.transcript')?.innerText.includes('Allowed')")
    await compose('hi')
    await button('Send')
    await wait("document.querySelector('.transcript')?.innerText.includes('Hello ACP')")
    assert.match(
      await js("document.querySelector('.transcript').innerText"),
      new RegExp(label + '|Hello'),
    )
    if (provider === 'gemini') await capture('acp-chat')
  }
  console.log('Gemini, Antigravity and OpenCode chats answered, asked permission and continued')
}
