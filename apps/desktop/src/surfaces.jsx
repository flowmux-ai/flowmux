// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useLayoutEffect, useState, useRef } from 'react'
import { Tool } from './icons'
const { service, send } = window.flowmux
const docs = new Map(),
  browserState = new Map(),
  chats = new Map()
export function pruneViews(ids) {
  for (const cache of [docs, browserState, chats, reviews])
    for (const id of cache.keys()) if (!ids.has(id)) cache.delete(id)
}
export const dirty = (id) => docs.get(id)?.dirty
const reviews = new Map()
export function reviewNotes(id) {
  if (!reviews.has(id)) reviews.set(id, {})
  return reviews.get(id)
}
export function prepareReview(id, body) {
  const c = conversation(id)
  c.draft = [c.draft, body].filter(Boolean).join('\n\n')
}
export const thread = (id) => chats.get(id)
function conversation(id) {
  if (!chats.has(id)) chats.set(id, { messages: [], draft: '', tokens: 0 })
  return chats.get(id)
}
export function viewEvent(event) {
  if (event.chat) {
    const c = conversation(event.chat)
    if (event.status) c.status = event.status
    if (event.sessionId) c.sessionId = event.sessionId
    if (event.usage) c.tokens += (event.usage.input_tokens || 0) + (event.usage.output_tokens || 0)
    if (event.text || event.error)
      c.messages.push({ body: event.text || event.error, error: !!event.error })
    let size = 0
    for (let i = c.messages.length - 1; i >= 0; i--) {
      size += c.messages[i].body.length
      if (i < c.messages.length - 200 || size > 2 * 1024 * 1024) {
        c.messages.splice(0, Math.min(i + 1, c.messages.length - 1))
        break
      }
    }
  } else if (event.browser) browserState.set(event.browser, event)
  window.dispatchEvent(new CustomEvent('view-update', { detail: event.chat || event.browser }))
}
function useView(id) {
  const [, update] = useState(0)
  useEffect(() => {
    const fn = (e) => {
      if (e.detail === id) update((n) => n + 1)
    }
    window.addEventListener('view-update', fn)
    return () => window.removeEventListener('view-update', fn)
  }, [id])
}
export function Chat({ tab }) {
  const { id, kind } = tab
  useView(id)
  const c = conversation(id),
    busy = c.status === 'working'
  const [draft, setDraft] = useState(c.draft)
  const end = useRef()
  useEffect(() => {
    end.current?.scrollIntoView({ block: 'nearest' })
  }, [c.messages.length, busy])
  const submit = () => {
    if (!draft.trim() || busy) return
    c.messages.push({ body: draft, own: true })
    c.draft = ''
    setDraft('')
    viewEvent({ chat: id, status: 'working' })
    service({ op: 'chat', id, prompt: draft, resume: c.sessionId }).catch((e) =>
      viewEvent({ chat: id, status: 'blocked', error: e.message }),
    )
  }
  return (
    <div className="conversation">
      <div className="location">{kind.cwd}</div>
      <div className="transcript">
        {c.messages.map((m, i) => (
          <div className={m.own ? 'question' : m.error ? 'reply warning' : 'reply'} key={i}>
            {m.body}
          </div>
        ))}
        <div ref={end}>{busy ? 'Working…' : ''}</div>
      </div>
      <div className="compose">
        <textarea
          placeholder="Message… "
          aria-label="Message"
          value={draft}
          onChange={(e) => {
            c.draft = e.target.value
            setDraft(c.draft)
          }}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault()
              submit()
            }
          }}
        />
        <div className="row">
          <span className="grow">{kind.agent} · Default</span>
          <button
            className="ok"
            onClick={busy ? () => service({ op: 'stopChat', id }) : submit}
            disabled={!busy && !draft.trim()}
          >
            {busy ? 'Stop' : 'Send'}
          </button>
        </div>
      </div>
    </div>
  )
}
export function Browser({ tab, ui, covered }) {
  const { id } = tab,
    box = useRef(),
    field = useRef()
  useView(id)
  const current = browserState.get(id) || {}
  const [error, setError] = useState('')
  const run = (action, extra = {}) =>
    service({ op: 'browser', id, window: ui.windowKey, action, ...extra }).catch((e) =>
      setError(e.message),
    )
  useEffect(() => {
    if (current.url && field.current !== ui.document.activeElement)
      field.current.value = current.url
  }, [current.url])
  useLayoutEffect(() => {
    const el = box.current,
      view = el.ownerDocument.defaultView
    if (covered) {
      run('hide')
      return
    }
    function position() {
      const r = el.getBoundingClientRect()
      const [x, y, width, height] = [r.x, r.y, r.width, r.height].map(Math.round)
      run('bounds', { bounds: { x, y, width, height }, url: tab.kind.initial_url })
    }
    const observer = new view.ResizeObserver(position)
    observer.observe(el)
    view.addEventListener('resize', position)
    position()
    return () => {
      observer.disconnect()
      view.removeEventListener('resize', position)
      run('hide')
    }
  }, [id, covered, ui.windowKey, ui.panels])
  return (
    <div className="web-pane">
      <form
        className="row"
        onSubmit={(e) => {
          e.preventDefault()
          const raw = field.current.value.trim()
          if (!raw) return
          const url = /^https?:\/\//i.test(raw) ? raw : 'https://' + raw
          setError('')
          field.current.blur()
          run('navigate', { url })
        }}
      >
        <Tool label="Back" name="back" run={current.back ? () => run('back') : null} />
        <Tool
          label="Forward"
          name="rightArrow"
          run={current.forward ? () => run('forward') : null}
        />
        <Tool label="Reload" name="reset" run={() => run('reload')} />
        <input
          aria-label="Address"
          ref={field}
          placeholder="Enter URL"
          defaultValue={current.url || ''}
          onFocus={(e) => e.target.select()}
        />
      </form>
      {error && <span className="warning">{error}</span>}
      <div className="grow" ref={box} />
    </div>
  )
}
const editorURL = new URL('dist/editor/index.html', window.location.href)
export function Editor({ tab, ui }) {
  const { id } = tab,
    frame = useRef()
  const [preview, showPreview] = useState(false)
  const [data, set] = useState(docs.get(id)),
    [error, fail] = useState('')
  useEffect(() => {
    let live = true
    if (!data)
      service({ op: 'read', id })
        .then((file) => {
          if (live) {
            docs.set(id, file)
            set(file)
          }
        })
        .catch((e) => {
          if (live) fail(e.message)
        })
    return () => {
      live = false
    }
  }, [id])
  useLayoutEffect(
    () => () => {
      data?.flush?.()
      if (data) delete data.flush
    },
    [data],
  )
  const attach = () => {
    const child = frame.current.contentWindow
    const emit = (message) =>
      child.flowmuxEditorHost.receive({ protocolVersion: 1, surfaceId: id, ...message })
    data.flush = () => emit({ type: 'flush_changes', requestId: 1 })
    child.webkit = {
      messageHandlers: {
        flowmuxEditor: {
          postMessage: async (raw) => {
            const m = JSON.parse(raw)
            if (m.surfaceId !== id || m.documentId !== id) return
            const ack = {
              documentId: id,
              documentVersion: m.documentVersion,
              changeSequence: m.changeSequence,
            }
            if (m.type === 'document_dirty') data.dirty = true
            if (m.type === 'document_changed') {
              data.content = m.content
              data.dirty = true
              emit({ ...ack, type: 'document_change_applied' })
            }
            if (m.type === 'save_requested') {
              try {
                data.version = await service({
                  op: 'save',
                  id,
                  version: data.version,
                  content: m.content,
                })
                if (data.content === m.content) data.dirty = false
                if (frame.current?.contentWindow === child) emit({ ...ack, type: 'save_completed' })
              } catch (e) {
                if (frame.current?.contentWindow === child)
                  emit({ ...ack, type: 'save_failed', reason: e.message, conflict: true })
              }
            }
            if (
              (m.type === 'close_requested' && !data.dirty) ||
              m.type === 'discard_close_requested'
            )
              send({ op: 'close', id })
            if (m.cursorLine)
              Object.assign(data, {
                cursorLine: m.cursorLine,
                cursorColumn: m.cursorColumn,
                scrollTop: m.scrollTop,
              })
          },
        },
      },
    }
    const doc = {
      id,
      name: data.name,
      relativePath: data.name,
      uri: 'file:///' + tab.kind.workspace_root.replaceAll('\\', '/').replace(/^\/+/, ''),
      content: data.content,
      version: 1,
      encoding: data.bom ? 'UTF-8 BOM' : 'UTF-8',
      eol: data.content.includes('\r\n') ? 'CRLF' : 'LF',
      dirty: !!data.dirty,
      readOnly: false,
      externalChange: false,
      cursorLine: data.cursorLine || 1,
      cursorColumn: data.cursorColumn || 1,
      scrollTop: data.scrollTop || 0,
    }
    emit({
      type: 'initialize_editor',
      documents: [doc],
      activeDocumentId: id,
      zoomPercent: 100,
      maxDocumentBytes: 4194304,
    })
  }
  useEffect(() => {
    const child = frame.current?.contentWindow
    if (child?.flowmuxEditorHost) appearance(child, ui.options, id)
  }, [ui.options])
  if (error) return <p className="warning">{error}</p>
  if (!data) return <p>Loading…</p>
  if (data.image)
    return (
      <div className="image-view">
        <img src={data.image} alt={tab.title} />
      </div>
    )
  const markdown = /\.(md|markdown|mdown)$/i.test(data.name)
  return (
    <>
      {markdown && (
        <div className="row md-actions">
          <button
            type="button"
            className={preview ? 'highlight' : ''}
            onClick={() => {
              data.flush?.()
              showPreview(!preview)
            }}
          >
            {preview ? 'Edit' : 'Markdown Preview'}
          </button>
        </div>
      )}
      {preview && (
        <iframe
          className="editor markdown"
          sandbox="allow-scripts"
          title="Markdown Preview"
          src="flowmux-doc://preview/markdown.html"
          onLoad={(e) => e.currentTarget.contentWindow.postMessage(data.content, '*')}
        />
      )}
      <iframe
        style={{ display: preview ? 'none' : undefined }}
        ref={frame}
        className="editor"
        src={editorURL.href + '?surface=' + id}
        title={tab.title}
        onLoad={() => {
          attach()
          appearance(frame.current.contentWindow, ui.options, id)
        }}
      />
    </>
  )
}
function appearance(child, opt, id) {
  const dark = opt.theme !== 'light'
  child.flowmuxEditorHost.receive({
    surfaceId: id,
    protocolVersion: 1,
    type: 'set_appearance',
    appearance: {
      dark,
      background: dark ? '#282c34' : '#ffffff',
      foreground: dark ? '#e7e9ee' : '#202334',
      cursor: dark ? '#fff4b3' : '#333333',
      selectionBackground: '#535b6d',
      selectionForeground: '#ffffff',
      minimapEnabled: opt.editor_minimap_enabled !== false,
      fontFamily: opt.font_family || 'monospace',
      fontSize: opt.font_size || 14,
    },
  })
}
