// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useLayoutEffect, useState, useRef } from 'react'
import { lightTheme, zoomSteps, validColor } from './themes'
import MarkdownIt from 'markdown-it'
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
  viewEvent({ chat: id, draft: [c.draft, body].filter(Boolean).join('\n\n') })
}
export const thread = (id) => chats.get(id)
function conversation(id) {
  if (!chats.has(id)) chats.set(id, { messages: [], draft: '', tokens: 0, files: [], queue: [] })
  return chats.get(id)
}
export function viewEvent(event) {
  if (event.chat) {
    const c = conversation(event.chat)
    if (event.checkpoint) {
      const own = c.messages.findLastIndex((m) => m.own)
      if (own !== -1) c.messages[own] = { ...c.messages[own], checkpoint: event.checkpoint }
    }
    if (event.preferences) Object.assign(c, event.preferences)
    if (event.draft !== undefined) c.draft = event.draft
    if (event.model) c.currentModel = event.model
    if (event.approval !== undefined) c.approval = event.approval
    if (event.delta) c.partial = (c.partial || '') + event.delta
    if (event.activity) c.activity = event.activity
    if (event.text || event.error) c.partial = ''
    if (event.status) {
      c.status = event.status
      if (c.status !== 'working') c.approval = null
      c.activity = event.activity || ''
      if (c.status === 'idle') c.partial = ''
      if (c.status === 'done' && c.queue.length)
        queueMicrotask(() => {
          if (chats.get(event.chat) === c && c.status === 'done' && c.queue.length)
            sendTurn(event.chat, c, c.queue.shift())
        })
    }
    if (event.sessionId) {
      if (!c.sessionId && !c.messages.length && !event.text) c.loading = true
      c.sessionId = event.sessionId
    }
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
  } else if (event.browser) {
    if (event.command) window.dispatchEvent(new CustomEvent('browser-key', { detail: event }))
    else browserState.set(event.browser, { ...browserState.get(event.browser), ...event })
  }
  window.dispatchEvent(new CustomEvent('view-update', { detail: event.chat || event.browser }))
}
function useView(id) {
  const [, update] = useState(0)
  useLayoutEffect(() => {
    const fn = (e) => {
      if (e.detail === id) update((n) => n + 1)
    }
    window.addEventListener('view-update', fn)
    return () => window.removeEventListener('view-update', fn)
  }, [id])
}
function sendTurn(id, c, turn) {
  c.messages.push({ body: turn.prompt, own: true, files: turn.files })
  viewEvent({ chat: id, status: 'working' })
  service({ op: 'chat', id, ...turn, resume: c.sessionId }).catch((e) => {
    viewEvent({ chat: id, status: 'blocked', error: e.message })
    if (!c.draft) {
      c.files = turn.files
      viewEvent({ chat: id, draft: turn.prompt })
    }
  })
}
let markdown
function renderAnswer(text) {
  if (!markdown) {
    markdown = new MarkdownIt({ html: false, breaks: true }).disable('image')
    markdown.renderer.rules.link_open = () => '<span class="chat-link">'
    markdown.renderer.rules.link_close = () => '</span>'
  }
  return markdown.render(text)
}
const Message = React.memo(function Message({ message: m, fork }) {
  const ref = useRef()
  const html = React.useMemo(
    () => (m.own || m.error || m.body.length > 200000 ? null : renderAnswer(m.body)),
    [m.body, m.own, m.error],
  )
  useLayoutEffect(() => {
    if (!html) return
    for (const block of ref.current.querySelectorAll('pre > code')) {
      const button = block.ownerDocument.createElement('button')
      button.className = 'code-copy'
      button.textContent = 'Copy code'
      button.onclick = () => window.flowmux.copy(block.textContent)
      block.before(button)
    }
  }, [html])
  return (
    <div className={'chat-message ' + (m.own ? 'question' : m.error ? 'reply warning' : 'reply')}>
      {fork && <Tool name="branch" label="Fork from here" run={() => fork(m.checkpoint)} />}
      <Tool name="copy" label="Copy message" run={() => window.flowmux.copy(m.body)} />
      {html ? (
        <div ref={ref} className="chat-md" dangerouslySetInnerHTML={{ __html: html }} />
      ) : (
        m.body
      )}
      {m.files?.map((path) => (
        <small key={path}>{path}</small>
      ))}
    </div>
  )
})
function Approval({ id, request }) {
  const [pending, setPending] = useState(false)
  const [error, fail] = useState('')
  const questions = request.questions || []
  const [answers, setAnswers] = useState(() => questions.map(() => ''))
  const change = (i, value) => setAnswers((old) => old.map((v, n) => (n === i ? value : v)))
  async function answer(label) {
    if (pending) return
    if (label === 'Answer' && answers.some((value) => !value.trim())) {
      fail('Answer every question before sending.')
      return
    }
    setPending(true)
    try {
      await service({
        op: 'answerChat',
        id,
        key: request.key,
        label,
        answers: label === 'Answer' ? answers : undefined,
      })
    } catch (e) {
      fail(e.message)
      setPending(false)
    }
  }
  return (
    <section className="chat-approval" aria-label={request.title}>
      <strong role="status">{request.title}</strong>
      {request.markdown ? (
        <div
          className="approval-plan"
          dangerouslySetInnerHTML={{ __html: renderAnswer(request.detail) }}
        />
      ) : (
        request.detail && (
          <pre dir="ltr" tabIndex={0}>
            {request.detail}
          </pre>
        )
      )}
      {questions.map((question, i) => (
        <fieldset key={i} disabled={pending}>
          <legend>{question.title}</legend>
          {question.options.map(({ label, description }, j) => (
            <label key={j}>
              <input
                type={question.multiple ? 'checkbox' : 'radio'}
                name={request.key + '-' + i}
                onChange={(e) => {
                  const boxes = e.currentTarget.closest('fieldset').querySelectorAll('label input')
                  change(
                    i,
                    question.options
                      .filter((_, idx) => boxes[idx].checked)
                      .map((o) => o.label)
                      .join(', '),
                  )
                }}
              />
              <span>
                {label}
                {description && <small>{description}</small>}
              </span>
            </label>
          ))}
          <input
            aria-label={question.title}
            type={question.secret ? 'password' : 'text'}
            placeholder="Your answer"
            value={answers[i]}
            autoComplete="off"
            maxLength={16384}
            onChange={(e) => change(i, e.target.value)}
          />
        </fieldset>
      ))}
      {error && <div className="warning">{error}</div>}
      <div className="row">
        {request.labels.map((label) => (
          <button key={label} disabled={pending} onClick={() => answer(label)}>
            {label}
          </button>
        ))}
      </div>
    </section>
  )
}
export function Chat({ tab, ui }) {
  const { id, kind } = tab
  useView(id)
  const c = conversation(id)
  const busy = c.status === 'working'
  useEffect(() => {
    if (!c.loading || !c.sessionId || c.loadingStarted) return
    c.loadingStarted = true
    service({ op: 'transcript', id, sessionId: c.sessionId })
      .then((rows) => {
        if (!c.messages.length && Array.isArray(rows)) c.messages = rows
      })
      .catch((e) => {
        c.activity = e.message
      })
      .finally(() => {
        if (chats.get(id) === c) {
          c.loading = false
          viewEvent({ chat: id })
        }
      })
  }, [id, c, c.sessionId, c.loading])
  const input = useRef(),
    scroll = useRef(),
    follow = useRef(true)
  const [find, setFind] = useState(null),
    [match, selectMatch] = useState(0)
  const [open, setOpen] = useState(false),
    [error, fail] = useState('')
  const [forking, setForking] = useState(false)
  const preferences = () => ({ model: c.model, effort: c.effort, plan: c.plan })
  const matches = []
  if (find)
    c.messages.forEach((m, i) => {
      if (m.body.toLowerCase().includes(find.toLowerCase())) matches.push(i)
    })
  const position = matches.length ? ((match % matches.length) + matches.length) % matches.length : 0
  const redraw = () => viewEvent({ chat: id })
  const draft = (value) => viewEvent({ chat: id, draft: value })
  const size = c.zoom || ui.options.chat_text_percent || 100
  const provider = kind.agent === 'claude' ? 'Claude Code' : 'Codex'
  const command =
    c.draft.startsWith('/') && !c.draft.includes(' ') && '/clear'.startsWith(c.draft) && open
  const mention = open && c.draft.match(/(?:^|\s)@([^\s@]*)$/)?.[1]
  const [choices, setChoices] = useState([]),
    [selected, choose] = useState(0)
  useEffect(() => {
    setChoices([])
    choose(0)
    if (typeof mention !== 'string') return
    let active = true
    const timer = setTimeout(
      () =>
        service({ op: 'mentions', id, query: mention })
          .then((list) => {
            if (active) setChoices(list)
          })
          .catch((e) => {
            if (active) fail(e.message)
          }),
      130,
    )
    return () => {
      active = false
      clearTimeout(timer)
    }
  }, [mention, id])
  const insertMention = (name) => {
    draft(
      c.draft.slice(0, -mention.length - 1) +
        '@' +
        (/\s/.test(name) ? JSON.stringify(name) : name) +
        ' ',
    )
    setOpen(false)
    focus()
  }
  const focus = () => input.current?.focus()
  useLayoutEffect(() => {
    if (find && matches.length)
      scroll.current.children[matches[position]]?.scrollIntoView({ block: 'center' })
    else if (follow.current) scroll.current.scrollTop = scroll.current.scrollHeight
  }, [c.messages.length, c.partial, busy, find, position])
  useLayoutEffect(() => {
    if (!ui.covered && ui.p?.content.active === id) focus()
  }, [ui.covered, ui.p?.content.active, id])
  useEffect(() => {
    const key = (e) => {
      if (
        ui.covered ||
        ui.p?.content.active !== id ||
        e.isComposing ||
        !(e.metaKey || e.ctrlKey) ||
        e.shiftKey
      )
        return
      if (e.key.toLowerCase() === 'f') {
        e.preventDefault()
        setFind('')
        return
      }
      if (!['+', '=', '-', '0'].includes(e.key)) return
      e.preventDefault()
      c.zoom =
        e.key === '0'
          ? undefined
          : e.key === '-'
            ? zoomSteps.filter((s) => s < size).pop() || 80
            : zoomSteps.find((s) => s > size) || 200
      redraw()
    }
    ui.document.addEventListener('keydown', key, true)
    return () => ui.document.removeEventListener('keydown', key, true)
  })
  const fresh = async () => {
    if (busy || c.loading || c.queue.length) return
    try {
      await service({ op: 'newConversation', id })
      const previous = preferences()
      chats.delete(id)
      Object.assign(conversation(id), previous)
      ui.freshChat(id)
      setOpen(false)
      fail('')
      setFind(null)
      redraw()
      focus()
    } catch (e) {
      fail(e.message)
    }
  }
  function submit() {
    if (!c.draft.trim() || c.loading) return
    if (c.draft.trim() === '/clear') return fresh()
    if (forking) return
    const turn = { prompt: c.draft, files: c.files, ...preferences() }
    c.files = []
    draft('')
    setOpen(false)
    fail('')
    follow.current = true
    if (busy) {
      c.queue.push(turn)
      redraw()
    } else sendTurn(id, c, turn)
    focus()
  }
  const canFork = c.sessionId && !busy && !forking && !c.loading && !c.queue.length
  async function forkConversation(checkpoint) {
    setForking(true)
    fail('')
    try {
      const child = await service({ op: 'forkChat', id, sessionId: c.sessionId, checkpoint })
      if (chats.get(id) === c) ui.resume({ ...child, preferences: preferences() })
    } catch (e) {
      fail(e.message)
    } finally {
      setForking(false)
    }
  }
  const handoff = () => {
    const history = c.messages
      .filter((m) => !m.error)
      .map((m) => (m.own ? '**You:** ' : '**' + provider + ':** ') + m.body)
      .join('\n\n')
      .slice(-49152)
    ui.resume({
      provider: kind.agent === 'codex' ? 'claude' : 'codex',
      draft:
        'Continue this conversation, which I had with ' +
        provider +
        '. Here is what was said:\n\n' +
        history +
        '\n\nContinue from where it stopped.',
    })
  }
  const chooseModel = () =>
    ui.ask('Model', c.model || '', (value) => {
      if (value && !/^[a-zA-Z0-9][a-zA-Z0-9_./:-]{0,99}$/.test(value))
        return fail('Invalid model name')
      c.model = value
      redraw()
    })
  const settings = (e) =>
    ui.menu(e, [
      ['Model…', chooseModel],
      [
        'Effort',
        ['Default', 'Low', 'Medium', 'High', ...(kind.agent === 'codex' ? ['Xhigh'] : [])].map(
          (name) => [
            name,
            () => {
              c.effort = name === 'Default' ? '' : name.toLowerCase()
              redraw()
            },
          ],
        ),
      ],
      [
        c.plan ? '✓ Plan' : 'Plan',
        () => {
          c.plan = !c.plan
          redraw()
        },
      ],
      ['New conversation', !busy && !forking && !c.loading && !c.queue.length && fresh],
      ['Fork conversation', canFork && (() => forkConversation())],
      ['Hand off to another agent', !!c.messages.length && !busy && handoff],
      ['Copy session ID', c.sessionId && (() => window.flowmux.copy(c.sessionId))],
      ['End session', busy ? () => service({ op: 'stopChat', id }) : () => ui.closeTab(ui.p, tab)],
    ])
  const attach = async () => {
    try {
      const names = await service({ op: 'attach', id })
      c.files = [...new Set([...c.files, ...names])].slice(0, 12)
      redraw()
      focus()
    } catch (e) {
      fail(e.message)
    }
  }
  const background = ui.options.theme_overrides?.chat_background
  return (
    <div
      className="conversation"
      style={{
        fontSize: size + '%',
        lineHeight: (ui.options.chat_line_height_percent || 150) / 100,
        background: validColor(background) ? background : undefined,
      }}
    >
      <div className="location row">
        <span title={kind.cwd} className="grow">
          {kind.cwd}
        </span>
        <small>
          {forking
            ? 'Forking…'
            : c.loading
              ? 'Loading history…'
              : busy
                ? c.approval
                  ? c.approval.questions
                    ? 'Waiting for answer'
                    : 'Waiting for approval'
                  : 'Working…'
                : c.status === 'blocked'
                  ? 'Error'
                  : c.sessionId
                    ? 'Ready'
                    : 'Ready to connect'}
        </small>
        <Tool
          name="search"
          label="Find in chat"
          run={() => {
            setFind(find === null ? '' : null)
            selectMatch(0)
          }}
        />
      </div>
      {find !== null && (
        <div className="row chat-find">
          <input
            autoFocus
            placeholder="Find"
            aria-label="Find"
            value={find}
            onChange={(e) => {
              setFind(e.target.value)
              selectMatch(0)
            }}
            onKeyDown={(e) => {
              if (e.key === 'Escape') {
                setFind(null)
                focus()
              }
              if (e.key === 'Enter') selectMatch(match + (e.shiftKey ? -1 : 1))
            }}
          />
          <small>
            {matches.length ? position + 1 : 0} / {matches.length}
          </small>
          <Tool name="up" label="Previous match" run={() => selectMatch(match - 1)} />
          <Tool name="down" label="Next match" run={() => selectMatch(match + 1)} />
          <Tool
            name="x"
            label="Close search"
            run={() => {
              setFind(null)
              focus()
            }}
          />
        </div>
      )}
      <div
        className="transcript"
        ref={scroll}
        onScroll={(e) => {
          const s = e.currentTarget
          follow.current = s.scrollHeight - s.scrollTop - s.clientHeight < 48
        }}
      >
        {c.messages.map((m, i) => (
          <div key={i} className={find && matches[position] === i ? 'match' : ''}>
            <Message
              message={m}
              fork={m.own && m.checkpoint && canFork ? forkConversation : null}
            />
          </div>
        ))}
        {c.partial && <div className="reply">{c.partial}</div>}
      </div>
      {c.approval && <Approval key={c.approval.key} id={id} request={c.approval} />}
      {!c.approval && c.activity && (
        <div className="chat-activity" title={c.activity}>
          {c.activity}
        </div>
      )}
      {error && <div className="warning">{error}</div>}
      {c.queue.map((t, i) => (
        <div className="row queued" key={i}>
          <span className="grow">{t.prompt}</span>
          <Tool
            name="up"
            label="Edit queued message"
            run={() => {
              c.queue.splice(i, 1)
              c.files = [...t.files, ...c.files]
              draft([t.prompt, c.draft].filter(Boolean).join('\n'))
              focus()
            }}
          />
          <Tool
            name="x"
            label="Remove queued message"
            run={() => {
              c.queue.splice(i, 1)
              redraw()
            }}
          />
        </div>
      ))}
      <div className="compose">
        {!!choices.length && typeof mention === 'string' && (
          <div className="mention-menu" role="listbox" aria-label="Files">
            {choices.map((name, index) => (
              <button
                key={name}
                role="option"
                aria-selected={index === selected}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => insertMention(name)}
              >
                {name}
              </button>
            ))}
          </div>
        )}
        {command && (
          <button
            className="slash"
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => {
              draft('/clear')
              setOpen(false)
              focus()
            }}
          >
            /clear　Start a new conversation in this tab
          </button>
        )}
        {c.files.length > 0 && (
          <div className="row files">
            {c.files.map((f) => (
              <button
                key={f}
                title={f}
                onClick={() => {
                  c.files = c.files.filter((x) => x !== f)
                  redraw()
                }}
              >
                {f.split(/[\\/]/).pop()} ×
              </button>
            ))}
          </div>
        )}
        <textarea
          ref={input}
          placeholder="Message…   / for commands"
          aria-label="Message"
          value={c.draft}
          onChange={(e) => {
            draft(e.target.value)
            setOpen(true)
            c.recall = null
          }}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || e.keyCode === 229) return
            if (
              choices.length &&
              typeof mention === 'string' &&
              ['Enter', 'Tab', 'ArrowUp', 'ArrowDown', 'Escape'].includes(e.key)
            ) {
              e.preventDefault()
              if (e.key === 'Escape') setOpen(false)
              else if (e.key === 'Enter' || e.key === 'Tab') insertMention(choices[selected])
              else {
                const i =
                  (selected + (e.key === 'ArrowUp' ? -1 : 1) + choices.length) % choices.length
                choose(i)
                input.current
                  .closest('.compose')
                  .querySelectorAll('[role=option]')
                  [i]?.scrollIntoView({ block: 'nearest' })
              }
              return
            }
            if (command && e.key === 'Escape') {
              e.preventDefault()
              setOpen(false)
              return
            }
            if (command && ['Tab', 'Enter'].includes(e.key) && c.draft !== '/clear') {
              e.preventDefault()
              draft('/clear')
              setOpen(false)
              return
            }
            if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault()
              submit()
            }
            if (
              (e.key === 'ArrowUp' && (!c.draft || c.recall != null)) ||
              (e.key === 'ArrowDown' && c.recall != null)
            ) {
              const prompts = c.messages.filter((m) => m.own).reverse()
              if (!prompts.length) return
              e.preventDefault()
              c.recall = Math.min(
                prompts.length - 1,
                (c.recall ?? -1) + (e.key === 'ArrowUp' ? 1 : -1),
              )
              draft(prompts[c.recall]?.body || '')
              if (c.recall < 0) c.recall = null
            }
          }}
        />
        <div className="row chat-controls">
          <button
            className="chat-settings"
            title="Chat settings"
            aria-label="Chat settings"
            onClick={settings}
          >
            {[provider, c.model || c.currentModel || 'Default', c.effort, c.plan && 'Plan']
              .filter(Boolean)
              .join(' · ')}{' '}
            ▾
          </button>
          <small className="grow">{c.tokens ? c.tokens.toLocaleString() + ' tokens' : ''}</small>
          <Tool name="paperclip" label="Attach files" run={attach} />
          {busy && <button onClick={() => service({ op: 'stopChat', id })}>Stop</button>}
          {(!busy || c.draft.trim()) && (
            <button
              className="ok"
              onClick={submit}
              disabled={forking || c.loading || !c.draft.trim()}
            >
              {busy ? 'Queue' : 'Send'}
            </button>
          )}
        </div>
      </div>
    </div>
  )
}
export function Downloads({ id }) {
  useView(id)
  const [error, fail] = useState('')
  const rows = browserState.get(id)?.downloads || []
  function action(command, download) {
    fail('')
    service({ op: 'browser', id, action: 'download', command, download }).catch((e) =>
      fail(e.message),
    )
  }
  return (
    <>
      <div className="row">
        <div className="grow" />
        <button
          type="button"
          title="Clear completed, cancelled, and failed downloads"
          disabled={!rows.some((r) => !r.active)}
          onClick={() => action('clear')}
        >
          Clear all
        </button>
      </div>
      {error && <div className="warning">{error}</div>}
      <div className="bookmark-list download-list">
        {!rows.length && <p>No downloads yet</p>}
        {rows.map((row) => {
          const complete = row.status === 'Complete'
          return (
            <div className="row download-row" key={row.id}>
              <button
                type="button"
                className="grow download-file"
                title={row.name}
                disabled={!complete}
                onClick={() => action('open', row.id)}
              >
                <bdi>{row.name}</bdi>
                {row.status ? (
                  <small role="status">{row.status}</small>
                ) : (
                  <progress max="1" value={row.progress ?? undefined} aria-label={row.name} />
                )}
              </button>
              <Tool
                name="folder"
                label="Show in folder"
                run={complete ? () => action('reveal', row.id) : null}
              />
              {row.active ? (
                <Tool
                  name="x"
                  label="Cancel download"
                  run={row.status ? null : () => action('cancel', row.id)}
                />
              ) : (
                <Tool name="trash" label="Remove from list" run={() => action('remove', row.id)} />
              )}
            </div>
          )
        })}
      </div>
    </>
  )
}
export function Bookmarks({ id, blank, open, close }) {
  const [items, setItems] = useState([])
  const [busy, setBusy] = useState(true)
  const [error, fail] = useState('')
  const add = useRef()
  async function refresh(action, url) {
    setBusy(true)
    fail('')
    try {
      setItems(await service({ op: 'browser', id, action, url }))
    } catch (e) {
      fail(e.message)
    } finally {
      setBusy(false)
    }
  }
  useEffect(() => {
    refresh('bookmarks')
  }, [id])
  useLayoutEffect(() => {
    if (!busy) add.current?.focus()
  }, [busy])
  return (
    <>
      <button type="button" ref={add} disabled={busy || blank} onClick={() => refresh('bookmark')}>
        Bookmark this page
      </button>
      {error && <div className="warning">{error}</div>}
      <div className="bookmark-list">
        {!busy && !items.length && <p>No bookmarks yet</p>}
        {busy && <p>Updating bookmarks…</p>}
        {items.map((item) => (
          <div className="row" key={item.url}>
            <button
              className="bookmark-entry grow"
              disabled={busy}
              title={item.url}
              onClick={() => {
                close()
                open(item.url)
              }}
            >
              <span>{item.title}</span>
              <small>{item.url}</small>
            </button>
            <Tool
              name="trash"
              label="Remove bookmark"
              run={busy ? null : () => refresh('removeBookmark', item.url)}
            />
          </div>
        ))}
      </div>
    </>
  )
}
export function Browser({ tab, ui, covered }) {
  const { id } = tab,
    box = useRef(),
    field = useRef()
  useView(id)
  const current = browserState.get(id) || {}
  const blank = !current.url || current.url === 'about:blank'
  const [compact, setCompact] = useState(false)
  const active = current.downloads?.filter((r) => r.active).length
  const downloadLabel = active ? 'Downloads — ' + active + ' in progress' : 'Downloads'
  const downloads = (e) => ui.menu(e, null, 'downloads', { id })
  const bookmarks = (e) =>
    ui.menu(e, null, 'bookmarks', {
      id,
      blank,
      open: (url) => {
        setError('')
        run('navigate', { url })
      },
    })
  const modifier = window.flowmux.platform === 'darwin' ? 'Cmd' : 'Ctrl'
  const [search, showSearch] = useState(false)
  const query = useRef()
  const zoom = current.zoom || 100
  const openSearch = () => {
    showSearch(true)
    requestAnimationFrame(() => query.current?.select())
  }
  const closeSearch = () => {
    showSearch(false)
    run('search')
    run('focus')
  }
  useLayoutEffect(() => {
    const key = (e) => {
      if (e.detail.browser !== id) return
      if (e.detail.command === 'address') field.current.select()
      if (e.detail.command === 'search') openSearch()
    }
    window.addEventListener('browser-key', key)
    return () => window.removeEventListener('browser-key', key)
  }, [id])
  useEffect(
    () => () => {
      if (search) run('search')
    },
    [id, search],
  )
  const [error, setError] = useState('')
  const run = (action, extra = {}) =>
    service({ op: 'browser', id, window: ui.windowKey, action, ...extra }).catch((e) =>
      setError(e.message),
    )
  useEffect(() => {
    if (current.url && field.current !== ui.document.activeElement)
      field.current.value = current.url === 'about:blank' ? '' : current.url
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
      setCompact(width < 560)
      run('bounds', { bounds: { x, y, width, height }, url: tab.kind.initial_url, blank })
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
  }, [id, covered, ui.windowKey, ui.panels, blank])
  return (
    <div
      className="web-pane"
      onKeyDown={(e) => {
        if (e.isComposing) return
        if (e.key === 'Escape' && search) return closeSearch()
        if (!(window.flowmux.platform === 'darwin' ? e.metaKey : e.ctrlKey) || e.altKey) return
        const key = e.key.toLowerCase()
        if (key === 'l') field.current.select()
        else if (key === 'f') openSearch()
        else if (['+', '=', '-', '0'].includes(key))
          run(key === '0' ? 'reset' : key === '-' ? 'out' : 'in')
        else return
        e.preventDefault()
      }}
    >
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
          defaultValue={blank ? '' : current.url}
          onFocus={(e) => e.target.select()}
        />
        {zoom !== 100 && (
          <button type="button" title="Reset page zoom" onClick={() => run('reset')}>
            {zoom}%
          </button>
        )}
        {!compact && <Tool name="bookmark" label="Bookmarks" run={bookmarks} />}
        {!compact && <Tool name="download" label={downloadLabel} run={downloads} />}
        <Tool
          name="more"
          label="Browser tools"
          run={(e) => {
            const anchor = e.currentTarget
            ui.menu(e, [
              ...(compact
                ? [
                    ['Bookmarks', () => bookmarks({ preventDefault() {}, currentTarget: anchor })],
                    [
                      downloadLabel,
                      () => downloads({ preventDefault() {}, currentTarget: anchor }),
                    ],
                  ]
                : []),
              [
                'Page zoom · ' + zoom + '%',
                [
                  ['Zoom out', zoom > 50 ? () => run('out') : null, modifier + '+-'],
                  ['Reset page zoom', () => run('reset'), modifier + '+0'],
                  ['Zoom in', zoom < 300 ? () => run('in') : null, modifier + '++'],
                ],
              ],
              ['Find in page', openSearch, modifier + '+F'],
              ['Developer tools', () => run('inspect')],
            ])
          }}
        />
      </form>
      {search && (
        <div role="search" className="row find-bar">
          <input
            aria-label="Find in page"
            placeholder="Find in page…"
            autoFocus
            ref={query}
            onChange={(e) => run('search', { text: e.target.value })}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                e.preventDefault()
                run('search', { text: e.target.value, next: true, previous: e.shiftKey })
              }
            }}
          />
          <span role="status">
            {current.ordinal || 0} / {current.matches || 0}
          </span>
          <Tool
            label="Previous match"
            name="up"
            run={() => run('search', { text: query.current.value, next: true, previous: true })}
          />
          <Tool
            label="Next match"
            name="down"
            run={() => run('search', { text: query.current.value, next: true })}
          />
          <Tool label="Close find" name="x" run={closeSearch} />
        </div>
      )}
      {error && <span className="warning">{error}</span>}
      <div className="grow" ref={box}>
        {blank && (
          <div className="blank-page">
            <img src="dist/flowmux.svg" alt="Flowmux" />
          </div>
        )}
      </div>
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
  const dark = !lightTheme(opt)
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
