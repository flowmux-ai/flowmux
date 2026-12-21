// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useLayoutEffect, useRef } from 'react'

// Render in the opaque document sandbox. Only an inert image enters the chat DOM.
export function inlineDiagram(block) {
  const frame = block.ownerDocument.createElement('iframe')
  frame.className = 'diagram-renderer'
  frame.inert = true
  frame.sandbox = 'allow-scripts'
  frame.src = 'flowmux-doc://preview/markdown.html'
  const { port1, port2 } = new MessageChannel()
  const stop = () => {
    clearTimeout(timer)
    port1.close()
    frame.remove()
  }
  const fallback = () => {
    stop()
    block.title = 'Could not render this Mermaid diagram. Showing the source instead.'
  }
  const timer = setTimeout(fallback, 15000)
  frame.onload = () => {
    // Chromium can fire load before the sandbox has a nonzero viewport.
    if (!frame.offsetWidth) return fallback()
    frame.contentWindow.postMessage(block.textContent, '*', [port2])
  }
  port1.onmessage = ({ data }) => {
    if (!data) return fallback()
    stop()
    const image = block.ownerDocument.createElement('img')
    image.alt = 'Mermaid diagram'
    image.className = 'chat-diagram'
    image.onerror = fallback
    image.onload = () => block.after(image)
    image.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(data)
  }
  block.ownerDocument.body.append(frame)
  return stop
}

// Parse in an inert template. The sandbox also excludes scripts, navigation of
// other frames, same-origin access, forms and downloads.
function documentSource(source) {
  const node = document.createElement('template')
  node.innerHTML = source
  for (const el of node.content.querySelectorAll('script,meta,base,iframe,object,embed,link,form,template,animate,set'))
    el.remove()
  for (const el of node.content.querySelectorAll('*'))
    for (const attr of [...el.attributes])
      if (/^(on|href|xlink:href|src|action|target)/i.test(attr.name)) el.removeAttribute(attr.name)
  return '<!doctype html><meta http-equiv="Content-Security-Policy" content="default-src \'none\'; style-src \'unsafe-inline\'; base-uri \'none\'; form-action \'none\'">' +
    '<style>body{overflow-wrap:anywhere}</style>' + node.innerHTML
}
export function Preview({ language, source, close }) {
  const ref = useRef()
  useLayoutEffect(() => {
    ref.current.showModal()
  }, [])
  const diagram = language === 'mermaid'
  return <dialog className="chat-preview" ref={ref} onClose={close}>
    <div className="row"><strong className="grow">{diagram ? 'Mermaid source' : language.toUpperCase() + ' preview'}</strong>
      {diagram && <button onClick={() => window.flowmux.copy(source)}>Copy code</button>}
      <button onClick={() => ref.current.close()}>Close</button></div>
    {diagram ? <pre><code>{source}</code></pre>
      : language === 'md' ? <iframe title="Markdown document" sandbox="allow-scripts"
      src="flowmux-doc://preview/markdown.html" onLoad={e => e.currentTarget.contentWindow.postMessage(source, '*')} />
      : <iframe title="Static document" sandbox="" srcDoc={documentSource(source)} />}
  </dialog>
}
