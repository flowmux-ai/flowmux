// SPDX-License-Identifier: GPL-3.0-or-later
// Opt-in, read-only API smoke test. Branches exist only inside this temporary profile.
const fs = require('node:fs/promises')
const path = require('node:path')
const { execFileSync } = require('node:child_process')
const { once } = require('node:events')
const assert = require('node:assert/strict')

module.exports = async ({ js, state, click, count, wait, capture }) => {
  const command = (q) => js('window.flowmux.send(' + JSON.stringify(q) + ')')
  const remote = process.env.FLOWMUX_TEST_GITHUB === 'live'
  for (const [branch, name] of [
    ['fix/sidebar-live-status', 'Sidebar'],
    ['design/chat-agent-bots', 'Chat'],
  ]) {
    const cwd = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, name)
    await fs.mkdir(cwd)
    const git = (...args) => execFileSync('git', args, { cwd, windowsHide: true })
    git('init', '-q', '-b', branch)
    git('remote', 'add', 'origin', 'https://github.com/flowmux-ai/flowmux.git')
    await command({ op: 'launch', name, cwd })
    await wait(
      'document.querySelector(".workspace.active strong")?.textContent===' + JSON.stringify(name),
    )
  }
  if (remote) {
    await count('.ws-pr', 2)
    assert.deepEqual(
      await js(
        'Array.from(document.querySelectorAll(".ws-pr"),b=>[b.textContent,b.dataset.state])',
      ),
      [
        ['#16', 'merged'],
        ['#13', 'open'],
      ],
    )
    await capture('github-sidebar')
    // The badge is a label; a click at its position selects the whole row.
    await js(
      '(()=>{const b=[...document.querySelectorAll(".ws-pr")].find(b=>b.closest(".workspace").querySelector("strong").textContent==="Sidebar");const r=b.getBoundingClientRect();document.elementFromPoint(r.x+4,r.y+r.height/2).click()})()',
    )
    await wait('document.querySelector(".workspace.active strong").textContent==="Sidebar"')
  } else {
    await count('.ws-pr', 0)
  }
  const server = require('node:http').createServer((req, res) =>
    res.end('<title>Local preview</title>'),
  )
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  try {
    const pane = state().spaces.find((w) => w.id === state().current).focus
    await command({ op: 'surface', pane, kind: 'chat', value: 'codex' })
    await count('.compose textarea', 1)
    await js(`{
      const el=document.querySelector('.compose textarea')
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(el,'Check PR links ${server.address().port}')
      el.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    await click('Send')
    await count('.reply .chat-link', 2)
    await count('.chat-pulls[open] .chat-pr', 1)
    const pr = 'document.querySelector(".chat-pr")'
    assert.equal(await js(pr + '.title'), 'https://github.com/flowmux-ai/flowmux/pull/16')
    if (remote)
      await wait(pr + '.textContent.startsWith("Pull request flowmux-ai/flowmux#16 · Merged · ")')
    else assert.equal(await js(pr + '.textContent'), 'flowmux-ai/flowmux#16')
    const history = await fs.readFile(
      path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'chat-history.json'),
      'utf8',
    )
    assert.doesNotMatch(history, /PRIVATE_TOOL_OUTPUT|gh pr create/)
    assert.deepEqual(
      Object.values(JSON.parse(history))
        .flat()
        .flatMap((row) => row.pulls || []),
      ['https://github.com/flowmux-ai/flowmux/pull/16'],
    )
    const first = 'document.querySelector(".reply .chat-link")'
    assert.equal(await js(first + '.title'), 'flowmux-ai/flowmux#16')
    await js(first + '.dispatchEvent(new PointerEvent("pointerover",{bubbles:true}))')
    await wait(first + '.dataset.loading===undefined')
    if (remote)
      await wait(first + '.title.startsWith("Pull request flowmux-ai/flowmux#16 · Merged · ")')
    await capture('github-chat')
    await js('document.querySelector(".chat-pulls summary").click()')
    await count('.chat-pulls[open]', 0)
    await js('document.querySelectorAll(".reply .chat-link")[1].click()')
    await count('.web-pane', 1)
    await count('.tab.is-active [role=tab][title="Local preview"]', 1)
    await wait('document.querySelector(".web-pane input")?.value.includes("/preview")')
    assert.equal(
      await js('document.querySelector(".web-pane").closest("[data-pane]").dataset.pane'),
      pane,
    )
    console.log(
      remote
        ? 'Two linked PRs and chat PR summary verified with gh'
        : 'Missing gh leaves ordinary chat links usable',
    )
    console.log('Live Markdown link opened in the original pane with no external navigation')
  } finally {
    server.closeAllConnections()
    server.close()
  }
}
