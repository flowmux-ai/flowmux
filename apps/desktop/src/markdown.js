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
  const diagram = event.ports[0]
  if (new TextEncoder().encode(event.data).length > 1024 * 1024) {
    main.textContent = 'Markdown exceeds the 1 MiB preview limit.'
    diagram?.postMessage(null)
    return
  }
  if (diagram) {
    const code = document.createElement('code')
    code.className = 'language-mermaid'
    code.textContent = event.data
    main.appendChild(document.createElement('pre')).append(code)
  } else main.innerHTML = md.render(event.data)
  if (main.querySelector('pre > code.language-mermaid')) {
    const script = document.createElement('script')
    script.src = './dist/editor/markdown.js'
    if (diagram) {
      script.onerror = () => diagram.postMessage(null)
      script.onload = async () => {
        try {
          await window.flowmuxMarkdownReady
          const svg = main.querySelector('.mermaid-chart svg')
          if (svg?.viewBox.baseVal.width && svg.viewBox.baseVal.height) {
            svg.setAttribute('width', svg.viewBox.baseVal.width)
            svg.setAttribute('height', svg.viewBox.baseVal.height)
          }
          diagram.postMessage(svg ? new XMLSerializer().serializeToString(svg) : null)
        } catch {
          diagram.postMessage(null)
        }
      }
    }
    document.body.append(script)
  }
}
window.addEventListener('message', show)
document.addEventListener('click', (e) => e.preventDefault())
