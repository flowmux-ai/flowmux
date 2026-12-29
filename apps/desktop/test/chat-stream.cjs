// SPDX-License-Identifier: GPL-3.0-or-later
// Stream a reply in small pieces and check every change to it.
const assert = require('node:assert/strict')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async ({ js, post, wait, count, capture }) => {
  await js(
    "window.flowmux.send({op:'surface',kind:'chat',value:'codex',pane:document.querySelector('.focused[data-pane]').dataset.pane})",
  )
  await count('.conversation', 1)
  const id = await js("document.querySelector('.tab.is-active').dataset.surface")
  for (let i = 0; i < 12; i++) {
    post({ chat: id, status: 'working', automatic: 'Earlier question ' + i })
    post({ chat: id, status: 'done', elapsed: 1, text: 'Earlier answer ' + i })
  }
  await count('.chat-turn', 12)
  const chart = 'flowchart LR\n' + Array.from({ length: 14 }, (_, i) => `  S${i % 4}[Step ${i % 4}] --> S${(i + 1) % 4}\n`).join('')
  const tall = 'flowchart TD\n  A --> B --> C --> D --> E --> F\n'
  const scenes = {
    nested: '1. First\n\n   ```mermaid\n   graph LR\n   A --> B\n   ```\n\n2. Second, ' + 'with more text. '.repeat(8),
    links: 'See [the guide](/a/very/long/path/' + 'folder/'.repeat(24) + 'guide.md) and **bold ' + 'text '.repeat(50) + '** then `code`.',
    code: 'Run this first.\n\n```js\nconst a = 1\nconst b = "two"\nconsole.log(a, b)\n```\n\nThen this.\n\n```sh\nls -la\npwd\n```\n\nDone.',
    diagram: 'The flow is below.\n\n```mermaid\n' + chart + '```\n\nEach step waits for the one before it. ' + 'More text follows. '.repeat(8),
    tall: 'A short source.\n\n```mermaid\n' + tall + '```\n\n' + 'It is taller than its source. '.repeat(8),
    broken: 'An invalid one.\n\n```mermaid\nnot a diagram\nat all\n```\n\n' + 'The source stays. '.repeat(8),
    prose: 'Some options\n- first\n- second\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n![logo](dist/flowmux.png)\n\n' + 'Text after the picture. '.repeat(8),
  }
  await js(`{
    const root = document.querySelector('.transcript')
    window.frames = null
    const record = painted => {
      const turn = document.querySelector('.chat-turn:last-child')
      const reply = turn?.querySelector('.reply')
      if (window.frames && reply) window.frames.push({
        height: Math.round(reply.offsetHeight),
        gap: painted ? Math.round(root.scrollHeight - root.clientHeight - root.scrollTop) : 0,
        top: Math.round(root.scrollTop),
        charts: reply.querySelectorAll('.chat-diagram').length,
        images: reply.querySelectorAll('.chat-media img').length,
        tail: reply.innerText.slice(-24),
      })
    }
    // Hidden windows paint one frame per second on some systems. Record each
    // change as well, and check the scroll position in painted frames, where a
    // new observer runs after the transcript's own.
    new MutationObserver(() => record()).observe(root, { childList: true, characterData: true, subtree: true })
    const sample = () => {
      const observer = new ResizeObserver(() => { observer.disconnect(); record(true) })
      observer.observe(root)
      requestAnimationFrame(sample)
    }
    sample()
  }`)
  const painted = () => js('new Promise(done => requestAnimationFrame(() => setTimeout(done)))')
  const failures = []
  for (const [name, text] of Object.entries(scenes)) {
    post({ chat: id, status: 'working', automatic: 'Scene ' + name })
    await wait(`document.querySelector('.chat-turn:last-child').innerText.includes('Scene ${name}')`)
    await js('window.frames = []; 0')
    const settled = async () => {
      await wait("!document.querySelector('.chat-turn:last-child [data-pending]:not([data-open])')")
      await count('.chat-turn:last-child .chat-media img', text.includes('![') ? 1 : 0)
    }
    const deltas = text.match(/[^]{1,3}/g)
    for (const [i, delta] of deltas.entries()) {
      // Text also has to follow a diagram or image that is already on screen.
      if (i === deltas.length - 15) await settled()
      post({ chat: id, delta })
      await delay(20)
    }
    await settled()
    await capture('chat-stream-' + name)
    post({ chat: id, status: 'done', elapsed: 1, text })
    await count('.chat-turn:last-child [data-final]', 1)
    for (let i = 0; i < 2; i++) await painted()
    const frames = await js('window.frames')
    const report = []
    frames.forEach((f, i) => {
      const last = frames[i - 1]
      if (!last) return
      if (f.height < last.height) report.push(['shrank', last.height, f.height, last.tail, f.tail])
      if (f.gap > 1) report.push(['not at the bottom', f.gap, f.tail])
      if (f.top < last.top) report.push(['scrolled up', last.top, f.top])
      if (f.charts < last.charts) report.push(['lost a diagram'])
      if (f.images < last.images) report.push(['lost an image'])
    })
    assert.ok(frames.length > 20, `Only ${frames.length} samples in ${name}`)
    console.log('Streamed', name, 'with', frames.length, 'samples')
    if (report.length) failures.push({ name, report })
  }
  assert.deepEqual(failures, [], JSON.stringify(failures))
  await js('window.frames = null')
  const code = 'const value = a < b && b > c\n'.repeat(700)
  const text = '~~~js\n' + code + '~~~\n\n'
  const reply = '.chat-turn:last-child .reply'
  const block = reply + ' code.language-js'
  post({ chat: id, status: 'working', automatic: 'Long code' })
  post({ chat: id, delta: text + 'More' })
  await count(block, 1)
  post({ chat: id, delta: ' text' })
  await wait(`document.querySelector('${reply}')?.textContent.includes('More text')`)
  assert.equal(await js(`document.querySelector('${block}').textContent`), code)
  assert.equal(await js(`document.querySelectorAll('${block} span').length`), 0)
  await count(reply + ' .code-copy', 1)
  post({ chat: id, status: 'done', text: text + 'More text', elapsed: 1 })
  await count('.chat-turn:last-child [data-final]', 1)
  await count(block + ' .hljs-keyword', 700)
  assert.equal(await js(`document.querySelector('${block}').textContent`), code)
  console.log('Long code stayed readable while streaming and received highlighting on completion')
}
