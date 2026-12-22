// SPDX-License-Identifier: GPL-3.0-or-later
import MarkdownIt from 'markdown-it'
import { webUrl } from '../github-links.cjs'
import { markdownTags } from './markdown-tags'
// This document runs in an opaque sandbox without a preload, network access or navigation.
const md = new MarkdownIt({ html: false, linkify: true }).disable('image')
md.linkify.set({ fuzzyLink: false, fuzzyEmail: false })
md.inline.ruler.before('html_inline', 'markdown_tags', markdownTags)

function links(main, port, files, fragment, at) {
  const headings = new Map(), suffixes = new Map()
  for (const h of main.querySelectorAll('h1,h2,h3,h4,h5,h6')) {
    const base = h.textContent.trim().toLowerCase()
      .replace(/[^\p{L}\p{N}\p{M}_ -]/gu, '').replaceAll(' ', '-')
    let key = base
    let n = suffixes.get(base) || 0
    while (headings.has(key)) key = base + '-' + ++n
    suffixes.set(base, n)
    headings.set(key, h)
  }
  function jump(hash) {
    if (hash === '#') return window.scrollTo(0, 0)
    try {
      headings.get(decodeURIComponent(hash.slice(1)).toLowerCase())?.scrollIntoView()
    } catch {}
  }
  for (const a of main.querySelectorAll('a[href]')) {
    const href = a.getAttribute('href')
    const url = webUrl(href)
    const local = files && href && !/^[\\/]|[:\\\x00-\x1f]/.test(href)
    if (!url && !href.startsWith('#') && !local) {
      a.removeAttribute('href')
      continue
    }
    if (!a.title) a.title = url || md.normalizeLinkText(href)
    a.addEventListener('click', (event) => {
      event.preventDefault()
      if (!event.isTrusted) return
      if (href.startsWith('#')) jump(href)
      else if (port) port.postMessage({ href: url || href, external: event.ctrlKey || event.metaKey })
      else if (url) window.location.assign(url)
    })
  }
  function start() {
    const block = at && main.children[Math.min(at[0], main.children.length - 1)]
    if (block) scrollBy(0, block.getBoundingClientRect().top - at[1])
    else if (fragment) jump(fragment)
  }
  // The frame can load before it has a viewport, and then nothing scrolls.
  if (innerHeight) start()
  else addEventListener('resize', start, { once: true })
  // Every new version loads a new frame. Report the block being read, because
  // diagrams above it change the height of the page.
  addEventListener('scrollend', () => {
    const index = Array.from(main.children).findIndex((el) => el.getBoundingClientRect().bottom > 0)
    if (index >= 0) port?.postMessage({ at: [index, main.children[index].getBoundingClientRect().top] })
  })
}

function show(event) {
  if (event.source !== window.parent) return
  const text = typeof event.data === 'string' ? event.data : event.data?.source
  if (typeof text !== 'string') return
  window.removeEventListener('message', show)
  const main = document.querySelector('main')
  const diagram = typeof event.data === 'string' ? event.ports[0] : null
  if (new TextEncoder().encode(text).length > 1024 * 1024) {
    main.textContent = 'Markdown exceeds the 1 MiB preview limit.'
    diagram?.postMessage(null)
    return
  }
  if (diagram) {
    const code = document.createElement('code')
    code.className = 'language-mermaid'
    code.textContent = text
    main.appendChild(document.createElement('pre')).append(code)
  } else {
    main.innerHTML = md.render(text)
    links(main, event.ports[0], event.data.files, event.data.fragment, event.data.at)
  }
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
document.addEventListener('auxclick', (e) => e.preventDefault())
