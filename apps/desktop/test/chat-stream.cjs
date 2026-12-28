// SPDX-License-Identifier: GPL-3.0-or-later
// Stream a reply in small pieces and check every painted frame.
const assert = require('node:assert/strict')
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
    const record = () => {
      const turn = document.querySelector('.chat-turn:last-child')
      const reply = turn?.querySelector('.reply')
      if (window.frames && reply) window.frames.push({
        height: Math.round(reply.offsetHeight),
        gap: Math.round(root.scrollHeight - root.clientHeight - root.scrollTop),
        top: Math.round(root.scrollTop),
        charts: reply.querySelectorAll('.chat-diagram').length,
        images: reply.querySelectorAll('.chat-media img').length,
        tail: reply.innerText.slice(-24),
      })
    }
    // A new observer runs after the transcript's own, just before the frame is painted.
    const sample = () => {
      const observer = new ResizeObserver(() => { observer.disconnect(); record() })
      observer.observe(root)
      requestAnimationFrame(sample)
    }
    sample()
  }`)
  // Pace the reply by painted frames, since a CI display can be slow.
  const painted = () => js('new Promise(done => requestAnimationFrame(() => setTimeout(done)))')
  const failures = []
  for (const [name, text] of Object.entries(scenes)) {
    post({ chat: id, status: 'working', automatic: 'Scene ' + name })
    await wait(`document.querySelector('.chat-turn:last-child').innerText.includes('Scene ${name}')`)
    await js('window.frames = []; 0')
    const deltas = text.match(/[^]{1,3}/g)
    for (const delta of deltas) {
      post({ chat: id, delta })
      await painted()
    }
    await wait("!document.querySelector('.chat-turn:last-child [data-pending]')")
    await count('.chat-turn:last-child .chat-media img', text.includes('![') ? 1 : 0)
    await capture('chat-stream-' + name)
    post({ chat: id, status: 'done', elapsed: 1, text })
    await count('.chat-turn:last-child [data-final]', 1)
    for (let i = 0; i < 10; i++) await painted()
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
    assert.ok(frames.length >= deltas.length, `${frames.length} frames for ${deltas.length} deltas in ${name}`)
    console.log('Streamed', name, 'in', frames.length, 'frames')
    if (report.length) failures.push({ name, report })
  }
  assert.deepEqual(failures, [], JSON.stringify(failures))
}
