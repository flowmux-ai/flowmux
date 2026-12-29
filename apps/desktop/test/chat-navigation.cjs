// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async ({ js, post, wait, click, count, capture, wc, win }) => {
  await js(
    "window.flowmux.send({op:'surface',kind:'chat',value:'codex',pane:document.querySelector('.focused[data-pane]').dataset.pane})",
  )
  await count('.tab', 2)
  await count('.conversation', 1)
  const id = await js("document.querySelector('.tab.is-active').dataset.surface")
  const png = JSON.stringify(Array.from(require('./local-image.cjs').png))
  const image = await js(
    '(async()=>{const bytes=new Uint8Array(' +
      png +
      ");return window.flowmux.service({op:'pasteImage',id:" +
      JSON.stringify(id) +
      ',files:[],bytes,preview:bytes})})()',
  )
  if (process.env.FLOWMUX_TEST_RICH) {
    post({ chat: id, status: 'working', automatic: '**Question** [site](https://example.org)' })
    post({ chat: id, status: 'done', elapsed: 1, usage: { input_tokens: 120, output_tokens: 31, cost: 0.02 }, text: '**Response** [site](https://example.org)\n\n' + 'text '.repeat(40000) })
    await count('.question strong, .reply strong', 2)
    await count('.chat-message .chat-link', 2)
    assert.doesNotMatch(await js("document.querySelector('.chat-turn').innerText"), /^Verify( again)?$/m)
    post({ chat: id, status: 'working', automatic: 'long line\n'.repeat(17) + 'last part' })
    post({ chat: id, status: 'done', elapsed: 1, text: 'OK' })
    await count('.fold-question', 1)
    const folded = "document.querySelector('.fold-question').parentElement.innerText.includes('last part')"
    assert.equal(await js(folded), false)
    await js("document.querySelector('.fold-question').click()")
    await wait(folded)
    await js("document.querySelector('.fold-question').click()")
    await wait('!' + folded)
    post({ chat: id, status: 'working', automatic: 'Math' })
    post({ chat: id, status: 'done', elapsed: 1, text: '- [x] $x^2$\n- [ ] pending\n\n$$\\sqrt{4}$$' })
    await count('.chat-math', 2)
    await count('.chat-md [aria-label=Completed]', 1)
    await count('.chat-md [aria-label=Incomplete]', 1)
    post({ chat: id, status: 'working', automatic: 'Code' })
    const sample = 'const value = "' + 'a'.repeat(150) + '"\n'
    post({ chat: id, status: 'done', elapsed: 1, text: '```js\n' + sample + '```' })
    await count('.chat-md .hljs-keyword', 1)
    await js("document.querySelector('.code-wrap').click()")
    await count('.chat-md code.wrap-lines', 1)
    assert.equal(await js("document.querySelector('code.wrap-lines').textContent"), sample)
    post({ chat: id, status: 'working', automatic: 'Media' })
    post({ chat: id, status: 'done', elapsed: 1, usage: { input_tokens: 12345, output_tokens: 1 }, text: '![local](dist/flowmux.png) ![remote](https://example.org/private.png)' })
    await count('.chat-media img', 1)
    assert.deepEqual(await js("Array.from(document.querySelectorAll('.turn-usage'), el => el.innerText)"),
      ['120 input tokens · 31 output tokens · $0.02', (await js('(12345).toLocaleString()')) + ' input tokens · 1 output token'])
    await js("document.querySelector('.chat-media img').click()")
    await count('.chat-preview img', 1)
    await js("document.querySelector('.chat-preview').close()")
    await count('.chat-preview', 0)
    const source = 'graph TD\nA[시작] --> B[Done]\n'
    const diagram = '```mermaid\n' + source + '```'
    post({ chat: id, status: 'working', automatic: 'Preview', delta: diagram })
    await count('.chat-turn > .reply .chat-diagram', 1)
    post({ chat: id, status: 'done', elapsed: 1, text: diagram + '\n\n```html\n<p>Hello</p>\n```' })
    await count('.chat-message.reply .chat-diagram', 1)
    await count('.diagram-renderer, .chat-preview', 0)
    assert.ok(await js("document.querySelector('.chat-diagram').height > 50"))
    assert.equal(await js("document.querySelector('code.language-mermaid').offsetHeight"), 0)
    await capture('chat-mermaid')
    // A finished diagram appears while the reply is still arriving, and later text keeps it.
    post({ chat: id, status: 'working', automatic: 'Live diagram' })
    const live = '.chat-turn:last-child > .reply'
    const type = async (text, step) => {
      for (const delta of text.match(/[^]{1,4}/g)) {
        post({ chat: id, delta })
        await delay(step)
      }
    }
    await type('Before\n\n```mermaid\ngraph LR\nLive --> Chart\n', 20)
    await delay(500)
    assert.equal(await js(`document.querySelectorAll('${live} .chat-diagram').length`), 0)
    await count(live + ' code.language-mermaid[data-pending]', 1)
    await capture('chat-mermaid-pending')
    let drawn
    const appear = count(live + ' .chat-diagram', 1).then(() => { drawn = true }, () => {})
    await type('```\n\n', 20)
    for (let i = 0; !drawn && i < 100; i++) await type('more', 100)
    assert.ok(drawn, 'A finished diagram should not wait for a pause in the reply')
    await appear
    await js(`{
      window.missingFrames = 0
      const check = () => {
        if (window.missingFrames == null) return
        if (!(document.querySelector('.chat-turn:last-child .reply .chat-diagram')?.height > 50)) window.missingFrames++
        requestAnimationFrame(check)
      }
      check()
    }`)
    const shown = await js(`document.querySelector('${live}').innerText.length`)
    await type(' after the diagram'.repeat(8), 20)
    await wait(`document.querySelector('${live}').innerText.length > ${shown} + 100`)
    await capture('chat-mermaid-live')
    post({ chat: id, status: 'done', elapsed: 1, text: 'Before\n\n```mermaid\ngraph LR\nLive --> Chart\n```\n\nafter' })
    await count('.chat-turn:last-child .chat-message.reply .chat-diagram', 1)
    assert.equal(await js('{ const missing = window.missingFrames; window.missingFrames = null; missing }'), 0,
      'The diagram should stay on screen while the reply continues')
    await count('.diagram-renderer', 0)
    await js("Array.from(document.querySelectorAll('.code-copy')).find(b => b.textContent === 'View text').click()")
    await count('.chat-preview[open] pre code', 1)
    assert.equal(await js("document.querySelector('.chat-preview code').textContent"), source)
    await capture('chat-mermaid-source')
    const { app, clipboard } = require('electron')
    const write = clipboard.writeText
    let copied
    clipboard.writeText = text => { copied = text }
    try {
      await js("Array.from(document.querySelectorAll('.chat-preview button')).find(b => b.innerText === 'Copy code').click()")
      for (let i = 0; copied == null && i < 100; i++) await delay(20)
      assert.equal(copied, source)
    } finally {
      clipboard.writeText = write
    }
    await js("document.querySelector('.chat-preview').close()")
    await count('.chat-preview', 0)
    await js("Array.from(document.querySelectorAll('.code-copy')).find(b => b.textContent === 'Preview').click()")
    await count('.chat-preview iframe[sandbox=""]', 1)
    await js("document.querySelector('.chat-preview button').click()")
    await count('.chat-preview', 0)
    post({ chat: id, status: 'working', automatic: 'Finished diagram' })
    post({ chat: id, status: 'done', elapsed: 1, text: '```mermaid\ngraph LR\nOnly --> Finished\n```' })
    await count('.chat-turn:last-child .chat-diagram', 1)
    await count('[data-pending]', 0)
    post({ chat: id, status: 'working', automatic: 'Invalid diagram' })
    post({ chat: id, status: 'done', elapsed: 1, text: '```mermaid\nnot a diagram\n```' })
    await count('code.language-mermaid[title]', 1)
    assert.equal(await js("document.querySelector('code.language-mermaid[title]').innerText.trim()"), 'not a diagram')
    await count('.diagram-renderer', 0)
    post({ chat: id, status: 'working', automatic: 'Permission' })
    const request = 'Run command\n{\n  "command": "git status"\n}'
    const label = 'Allow once · Allowed automatically by an experimental option'
    post({ chat: id, receipt: { title: 'Agent permission request', detail: request, label } })
    await count('.chat-receipt pre', 1)
    assert.equal(await js("document.querySelector('.chat-receipt pre').textContent"), request)
    await capture('chat-automatic-approval')
    post({ chat: id, status: 'done', elapsed: 1, text: 'OK' })
    const readme = require('node:path').resolve(__dirname, '../README.md').replaceAll('\\', '/')
    const fileUrl = require('node:url').pathToFileURL(readme).href
    const spaced = require('node:path').join(app.getPath('userData'), '한글 문서.md').replaceAll('\\', '/')
    require('node:fs').writeFileSync(spaced, '')
    const answer = '[보고서](' + fileUrl + ')\n\n[한글 문서](docs/한글 문서.md)\n\n`README.md`\n\n' +
      spaced + ' 확인\n\n`' + spaced + '`\n\n/plan 없는 파일.md `cat README.md`'
    post({ chat: id, status: 'working', automatic: '문서 확인: ~/notes/한글.md:3' })
    post({ chat: id, status: 'done', elapsed: 1, text: answer })
    const last = ".chat-turn:last-child .chat-link[data-file]"
    await count(last, 6)
    assert.deepEqual(
      await js(`Array.from(document.querySelectorAll('${last}'), a => [a.innerText, a.dataset.file])`),
      [
        ['~/notes/한글.md:3', '~/notes/한글.md:3'],
        ['보고서', readme],
        ['한글 문서', 'docs/한글 문서.md'],
        ['README.md', 'README.md'],
        [spaced, spaced],
        [spaced, spaced],
      ],
    )
    await capture('chat-file-links')
    await js(`document.querySelector('.reply .chat-link[data-file="${readme}"]').click()`)
    await wait("document.querySelector('.tab.is-active')?.innerText.includes('README.md')")
    await count('iframe.editor.markdown:not([hidden])', 1)
    return
  }
  const rows = []
  const patch = '@@ -1 +1 @@\n- old\n+ <img src=x onerror=alert(1)>\n'
  const longReply =
    '현재 작업 디렉터리는 프로젝트 루트입니다. 새 탭에서도 같은 위치에서 작업을 이어갈 수 있습니다. ' +
    '터미널에서 아래 명령을 실행하면 현재 경로를 확인할 수 있습니다.\n\n' +
    '| 환경 | 명령어와 참고 문서 |\n| --- | --- |\n' +
    '| Bash | **pwd**<br>[GNU Bash 매뉴얼](https://www.gnu.org/software/bash/manual/) |\n' +
    '| PowerShell | **Get-Location**<br />https://learn.microsoft.com/powershell/ |\n\n' +
    '```diff\n' + patch + '```'
  const replies = {
    1: 'Only in the reply · 첫 답변',
    2: 'Earlier reply repeated repeated repeated',
    77: '완료했습니다.',
    78: '문단의 길이에 맞춰 줄을 바꿉니다. '.repeat(8),
    79: '```sh\necho ' + 'x'.repeat(180) + '\n```',
    80: 'The command stopped before it finished.',
  }
  for (let i = 1; i <= 80; i++) {
    rows.push({
      own: true,
      body: i === 1 ? '첫 번째 질문\n  다음 줄' : i === 3 ? '' : 'Inspect workspace ' + i,
      ...(i === 3 ? { files: [image] } : {}),
    })
    if (i === 2) rows.push({ own: true, steered: true, body: '추가 지시' })
    rows.push({
      body: replies[i] ?? 'Result ' + i + '\n\n```sh\npwd\n```',
      ...(i === 80 ? { outcome: 'Failed', error: true } : {}),
    })
  }
  post({ chat: id, branch: { sessionId: 'fixture', rows } })
  await count('.chat-rail button', 30)
  await count('.chat-turn', 24)
  await count('.chat-rail .current.failed', 1)
  const rail = "document.querySelector('.chat-rail')"
  const history = "document.querySelector('.transcript')"
  const first = "document.querySelector('.chat-rail button')"
  const state = () =>
    js('[' + history + '.scrollTop,' + history + '.scrollHeight,' + history + '.clientHeight]')
  const tap = async (key) =>
    js(
      "document.activeElement.dispatchEvent(new KeyboardEvent('keydown',{key:" +
        JSON.stringify(key) +
        ',bubbles:true,cancelable:true}))',
    )
  const input = async (text) =>
    js(
      "{const input=document.activeElement;Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input," +
        JSON.stringify(text) +
        ");input.dispatchEvent(new Event('input',{bubbles:true}))}",
    )
  await wait(history + '.scrollTop>0')
  await count('.chat-earlier', 1)
  await count('.chat-rail-gap', 29)
  const metrics = []
  const checkReplies = async () => {
    assert.ok(await js(`Array.from(document.querySelectorAll('.transcript .reply')).every(el => {
      const row = el.parentElement.getBoundingClientRect()
      const bubble = el.getBoundingClientRect()
      const width = Math.min(row.width * .95, row.width - 32, Math.max(1092, row.width * .75))
      if (bubble.left !== row.left || Math.abs(bubble.width - width) > 1) return false
      const code = el.querySelector('pre > code')
      if (code && code.getBoundingClientRect().right > el.querySelector('.code-copy').getBoundingClientRect().left)
        return false
      if (!el.classList.contains('chat-message')) return true
      const copy = el.querySelector(':scope > .tool').getBoundingClientRect()
      return copy.left > bubble.right && copy.right <= row.right && copy.width >= 24
    })`), 'All replies should share the available width and leave room for the copy button')
    const sizes = await js(`(() => {
      const md = document.querySelector('[data-turn="77"] .reply .chat-md')
      return {
        row: md.closest('.chat-turn').clientWidth,
        bubble: md.closest('.reply').offsetWidth,
        body: md.clientWidth,
        paragraph: md.querySelector('p').offsetWidth,
      }
    })()`)
    assert.equal(sizes.paragraph, sizes.body, 'Prose should wrap at the inside edge of the reply')
    console.log('Reply widths in pixels', sizes)
  }
  async function sample(name) {
    await delay(120)
    const counts = await js(
      "({nodes:document.querySelectorAll('.transcript *').length,turns:document.querySelectorAll('.chat-turn').length,composer:document.querySelector('.compose').offsetWidth,pane:document.querySelector('.conversation').clientWidth})",
    )
    const { clampWidth } = require('../chat-navigation.cjs')
    assert.ok(
      Math.abs(counts.composer - Math.min(counts.pane - 32, clampWidth(counts.pane) - 16)) <= 1,
      JSON.stringify(counts),
    )
    if (process.env.FLOWMUX_CAPTURE) {
      await wc.debugger.sendCommand('HeapProfiler.collectGarbage')
      counts.heap = (await wc.debugger.sendCommand('Runtime.getHeapUsage')).usedSize
    }
    metrics.push({ name, ...counts })
  }
  await sample('initial')
  await checkReplies()
  await capture('chat-widths')
  assert.ok(await js(rail + ".querySelectorAll('.in-view').length>0"))
  await js(first + '.focus()')
  await tap('End')
  assert.equal(await js('document.activeElement.dataset.index'), '79')
  await tap('Home')
  await tap('ArrowDown')
  assert.equal(await js('document.activeElement.dataset.index'), '2')
  assert.match(await js("document.activeElement.getAttribute('aria-label')"), /Image$/)
  await tap('ArrowUp')
  assert.equal(await js('document.activeElement.dataset.index'), '0')
  await js(first + ".dispatchEvent(new MouseEvent('mouseover',{bubbles:true}))")
  await count('.chat-rail-preview', 1)
  const preview = await js("document.querySelector('.chat-rail-preview').innerText")
  assert.equal(preview, '첫 번째 질문 다음 줄')
  await capture('rail-preview')
  await js(first + '.click()')
  await count('.chat-turn', 80)
  await wait("document.querySelector('.chat-thumbnail')?.naturalWidth>0")
  await sample('all')
  await wait(history + '.scrollTop<24')
  await count('.chat-latest', 1)
  await js(
    rail + ".dispatchEvent(new WheelEvent('wheel',{deltaY:80,bubbles:true,cancelable:true}))",
  )
  await wait(rail + ".querySelector('.current').dataset.index==='1'")
  await wait(history + '.scrollTop>30')
  const switchAway = async () => {
    await js("document.querySelector('.tab:not(.is-active) [role=tab]').click()")
    await count('.conversation', 0)
  }
  const returnToChat = async () => {
    await js(`window.flowmux.send({op:'activate', id:${JSON.stringify(id)}})`)
    await count('.conversation', 1)
  }
  await switchAway()
  await returnToChat()
  assert.equal(await js("document.querySelectorAll('.chat-turn').length"), 80)
  await wait(rail + ".querySelector('.current').dataset.index==='1'")
  await wait("Math.abs(document.querySelector('[data-turn=\"1\"]').offsetTop-" + history + ".scrollTop)<2")
  console.log('Rail sampling, keyboard, prompt preview and wheel navigation passed')
  await click('Jump to latest')
  await count('.chat-turn', 24)
  await sample('returned')
  assert.equal(metrics[2].nodes, metrics[0].nodes)
  assert.ok(metrics[2].nodes < metrics[1].nodes / 2)
  await count('.chat-latest', 0)
  await js("document.querySelector('.chat-earlier').click()")
  await count('.chat-turn', 48)
  const y = await js(
    'document.querySelector(\'[data-turn="56"]\').getBoundingClientRect().top-' +
      history +
      '.getBoundingClientRect().top',
  )
  assert.ok(Math.abs(y) <= 2, 'Next page displaced the old first prompt by ' + y)
  await click('Jump to latest')
  await click('Conversation outline')
  await count('.chat-outline-list button', 80)
  await wait("document.activeElement.matches('.chat-outline-popup input')")
  await capture('rail-outline')
  await input('ONLY IN THE REPLY')
  await count('.chat-outline-list button', 1)
  await tap('Enter')
  await count('.chat-outline-popup', 0)
  await wait(rail + ".querySelector('.current').dataset.index==='0'")
  await click('Jump to latest')
  await click('Conversation outline')
  await input('추가 지시')
  await count('.chat-outline-list button', 1)
  assert.match(await js("document.querySelector('.chat-outline-list button').innerText"), /^2\./)
  await tap('Escape')
  await count('.chat-outline-popup', 0)
  await js(
    "document.dispatchEvent(new KeyboardEvent('keydown',{key:'f',ctrlKey:true,bubbles:true}))",
  )
  await count('.chat-find input', 1)
  await input('Earlier reply')
  await wait("document.querySelector('.transcript .match')?.innerText.includes('Earlier reply')")
  await input('repeated')
  await wait("document.querySelector('.chat-find small').innerText === '1 / 3'")
  const offset = "Array.from(CSS.highlights.get('chat-hit'))[0].startOffset"
  const firstHit = await js(offset)
  await click('Next match')
  await wait(offset + ' === ' + (firstHit + 9))
  await click('Next match')
  await wait(offset + ' === ' + (firstHit + 18))
  await click('Close search')
  await click('Jump to latest')
  await count('.chat-turn', 24)
  const top = await state()
  assert.ok(Math.abs(top[0] + top[2] - top[1]) < 2)
  console.log('Search, earlier page anchoring, turns grouped and 24-turn collapse passed')
  await js(history + '.scrollTop-=120')
  await count('.chat-latest', 1)
  const old = (await state())[0]
  await switchAway()
  post({ chat: id, automatic: '현재 작업 위치를 어떻게 확인해?', status: 'working', delta: longReply })
  await returnToChat()
  await count('.chat-turn > .reply', 1)
  await count('.chat-turn:last-child [data-final], .warning[data-final], .question[data-final]', 0)
  const timer = "document.querySelector('.chat-turn:last-child > .reply + .chat-turn-time')"
  await wait(timer + "?.innerText.startsWith('Working… · ')")
  const initial = await js(timer + '.innerText')
  await wait(timer + '.innerText !== ' + JSON.stringify(initial))
  await count('.chat-turn > .reply td br', 2)
  await count('.chat-turn > .reply td .chat-link', 2)
  await count('.chat-turn > .reply .chat-diff .add', 1)
  await count('.chat-turn > .reply img', 0)
  await checkReplies()
  await wait("document.querySelector('.chat-latest')?.innerText.includes('New messages')")
  assert.ok(Math.abs((await state())[0] - old) < 2)
  post({ chat: id, approval: { key: 'fixture', title: 'Allow command', labels: ['Deny'] } })
  await count('.chat-rail .waiting', 1)
  await capture('rail-unread')
  await click('Jump to latest')
  await count('.chat-rail .waiting.current', 1)
  post({ chat: id, approval: null })
  await count('.chat-rail .waiting', 0)
  await wait(timer + "?.innerText.startsWith('Working… · ')")
  await capture('chat-working-time')
  post({ chat: id, status: 'done', text: longReply, elapsed: 90 })
  await wait(
    "document.querySelector('.chat-turn:last-child .chat-turn-time')?.innerText === 'Completed · 1m 30s'",
  )
  await count('.chat-message.reply td .chat-link', 2)
  await count('.chat-message.reply .chat-diff .del', 1)
  await count('.chat-turn:last-child .reply[data-final]', 1)
  const border = selector => js(`getComputedStyle(document.querySelector('${selector}')).borderTopColor`)
  const finalReply = '.chat-turn:last-child .reply'
  const normal = await border(finalReply)
  assert.notEqual(normal, await border('.reply.warning'))
  assert.equal(await js("document.querySelector('.reply .chat-diff').textContent"), patch)
  await count('.chat-turn', 24)
  await capture('chat-replies')
  const light = await js("document.documentElement.classList.toggle('light')")
  assert.notEqual(await border(finalReply), normal)
  await capture('chat-replies-alt-theme')
  await js("document.documentElement.classList.toggle('light', " + !light + ")")
  const pane = "document.querySelector('.conversation').clientWidth"
  const frame = win.getContentSize()[0] - (await js(pane))
  win.setContentSize(frame + 512, 720)
  await wait(
    pane +
      "===512 && document.querySelector('.compose').offsetWidth===480 && document.querySelector('.chat-rail-track').offsetWidth>0",
  )
  win.setContentSize(frame + 511, 720)
  await wait(pane + '===511')
  await wait("document.querySelector('.chat-rail-track').offsetWidth===0")
  await sample('narrow')
  await checkReplies()
  const footer = "document.querySelector('.chat-time')"
  assert.ok(await js(footer + '.scrollWidth <= ' + footer + '.clientWidth'))
  await capture('chat-replies-narrow')
  console.log('RAIL_METRICS ' + JSON.stringify(metrics))
  await click('Conversation outline')
  await count('.chat-outline-list button', 81)
  await capture('rail-narrow')
  assert.ok(
    await js("document.querySelector('.compose').getBoundingClientRect().bottom<=innerHeight"),
  )
  assert.ok(await js(history + '.scrollWidth<=' + history + '.clientWidth'))
  await tap('Escape')
  console.log('Unread marker, pending approval, follow and narrow outline passed')
  win.setContentSize(frame + 1400, 720)
  await wait(pane + ' > 511')
  await checkReplies()
  await capture('chat-replies-wide')
  // Other systems can limit a window to the size of the screen.
  if (process.platform !== 'linux') return
  win.setContentSize(frame + 2300, 900)
  await wait(pane + ' > 2000')
  await checkReplies()
  await capture('chat-replies-full')
}
