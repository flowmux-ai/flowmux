// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useLayoutEffect, useRef } from 'react'
import { webUrl } from '../github-links.cjs'

export function MarkdownFrame({ source, id, openFile, fragment, at, onRead, onError, className, hidden }) {
  const channel = useRef()
  useLayoutEffect(() => () => channel.current?.close(), [])
  function load({ currentTarget: frame }) {
    const { port1, port2 } = new MessageChannel()
    channel.current?.close()
    channel.current = port1
    port1.onmessage = async ({ data }) => {
      if (data?.at) return onRead?.(data.at)
      const pane = frame.closest('[data-pane]')?.dataset.pane
      if (!frame.isConnected || frame.hidden || !pane || typeof data?.href !== 'string') return
      const url = webUrl(data.href)
      try {
        if (!url) await openFile?.(data.href, pane)
        else if (data.external) await window.flowmux.service({ op: 'openWebLink', id, url })
        else window.flowmux.send({ op: 'surface', pane, kind: 'browser', value: url })
      } catch (error) {
        onError(error.message)
      }
    }
    frame.contentWindow.postMessage({ source, files: !!openFile, fragment, at }, '*', [port2])
  }
  return <iframe className={className} hidden={hidden} title={openFile ? 'Markdown Preview' : 'Markdown document'}
    sandbox="allow-scripts" src="flowmux-doc://preview/markdown.html" onLoad={load} />
}

// Diagrams by source. A streaming reply replaces its Markdown on each delta.
const drawings = new Map()
// Render in the opaque document sandbox. Only an inert image enters the chat DOM.
function draw(source, document) {
  const drawing = {}
  const frame = document.createElement('iframe')
  frame.className = 'diagram-renderer'
  frame.inert = true
  frame.sandbox = 'allow-scripts'
  frame.src = 'flowmux-doc://preview/markdown.html'
  const { port1, port2 } = new MessageChannel()
  drawing.ready = new Promise(resolve => {
    const finish = image => {
      clearTimeout(timer)
      port1.close()
      frame.remove()
      drawing.done = true
      drawing.image = image
      resolve()
    }
    // The renderer did not answer, so the source may still be valid.
    const abandon = () => {
      if (drawings.get(source) === drawing) drawings.delete(source)
      finish()
    }
    const timer = setTimeout(abandon, 15000)
    frame.onload = () => {
      // Chromium can fire load before the sandbox has a nonzero viewport.
      if (!frame.offsetWidth) return abandon()
      frame.contentWindow.postMessage(source, '*', [port2])
    }
    port1.onmessage = ({ data }) => {
      if (!data) return finish()
      const image = document.createElement('img')
      image.alt = 'Mermaid diagram'
      image.className = 'chat-diagram'
      image.onerror = () => finish()
      image.onload = () => finish(image)
      image.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(data)
    }
  })
  document.body.append(frame)
  return drawing
}
export const hasDiagram = block => drawings.has(block.textContent)
export function inlineDiagram(block) {
  const source = block.textContent
  let drawing = drawings.get(source)
  if (!drawing) {
    if (drawings.size >= 100) drawings.delete(drawings.keys().next().value)
    drawings.set(source, drawing = draw(source, block.ownerDocument))
  }
  let shown, stopped
  const place = image => {
    drawing.image = image
    if (stopped) return
    delete block.dataset.pending
    block.after(shown = image)
  }
  const show = () => {
    const { image } = drawing
    if (stopped) return
    if (!image) {
      delete block.dataset.pending
      block.title = 'Could not render this Mermaid diagram. Showing the source instead.'
    }
    // Moving a loaded image shows it in the same frame. A copy has to load first.
    else if (!image.isConnected && image.ownerDocument === block.ownerDocument) place(image)
    else {
      const copy = image.cloneNode()
      copy.onload = () => place(copy)
    }
  }
  if (drawing.done) show()
  else drawing.ready.then(show)
  return () => {
    stopped = true
    shown?.remove()
  }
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
export function Preview({ language, source, close, id }) {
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
      : language === 'md' ? <MarkdownFrame source={source} id={id} onError={console.error} />
      : <iframe title="Static document" sandbox="" srcDoc={documentSource(source)} />}
  </dialog>
}
