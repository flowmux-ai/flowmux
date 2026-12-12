// SPDX-License-Identifier: GPL-3.0-or-later
import MarkdownIt from 'markdown-it'
// This document runs in an opaque sandbox without a preload, network access or navigation.
const md = new MarkdownIt({ html: false }).disable('image')
md.renderer.rules.link_open = () => '<span>'
md.renderer.rules.link_close = () => '</span>'
function show(event) {
  if (event.source !== window.parent || typeof event.data !== 'string') return
  window.removeEventListener('message', show)
  const main = document.querySelector('main')
  if (new TextEncoder().encode(event.data).length > 1024 * 1024) {
    main.textContent = 'Markdown exceeds the 1 MiB preview limit.'
    return
  }
  main.innerHTML = md.render(event.data)
  if (main.querySelector('pre > code.language-mermaid')) {
    const script = document.createElement('script')
    script.src = './dist/editor/markdown.js'
    document.body.append(script)
  }
}
window.addEventListener('message', show)
document.addEventListener('click', (e) => e.preventDefault())
