// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useLayoutEffect, useRef } from 'react'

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
  const markdown = language === 'mermaid' || language === 'md'
  const text = language === 'mermaid' ? '```mermaid\n' + source + '\n```' : source
  return <dialog className="chat-preview" ref={ref} onClose={close}>
    <div className="row"><strong className="grow">{language.toUpperCase()} preview</strong>
      <button onClick={() => ref.current.close()}>Close</button></div>
    {markdown ? <iframe title="Diagram or document" sandbox="allow-scripts"
      src="flowmux-doc://preview/markdown.html" onLoad={e => e.currentTarget.contentWindow.postMessage(text, '*')} />
      : <iframe title="Static document" sandbox="" srcDoc={documentSource(source)} />}
  </dialog>
}
