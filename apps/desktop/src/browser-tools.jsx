// SPDX-License-Identifier: GPL-3.0-or-later
import React, { useEffect, useState } from 'react'
import { prepareReview } from './surfaces'
import { pasteToAgent } from './terminal'

// The fields stay out of React state. The dialog sends them once and is gone.
export function SignIn({ accept, cancel }) {
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault()
        const { username, password } = e.currentTarget.elements
        accept({ username: username.value, password: password.value })
      }}
    >
      <input
        autoFocus
        type="text"
        name="username"
        aria-label="User name"
        placeholder="User name"
        autoComplete="off"
        spellCheck={false}
      />
      <input
        type="password"
        name="password"
        aria-label="Password"
        placeholder="Password"
        autoComplete="off"
      />
      <div className="actions">
        <button type="button" onClick={cancel}>
          Cancel
        </button>
        <button type="submit" className="ok">
          Sign in
        </button>
      </div>
    </form>
  )
}
export function CookieImport({ scope, call, close, persistent }) {
  const [index, select] = useState(''),
    [consent, approve] = useState(false)
  const [busy, working] = useState(false),
    [status, report] = useState(''),
    [canReload, allowReload] = useState(false)
  return (
    <section aria-label="Import cookies" className="site-tools">
      <div className="row">
        <strong className="grow">Import cookies for {scope.host}</strong>
        <button onClick={close} disabled={busy}>
          Close
        </button>
      </div>
      <p>
        Matching cookies will be replaced across tabs in this Flowmux profile.{' '}
        {persistent
          ? 'Imported cookies with an expiry date can persist after closing Flowmux.'
          : 'Imported logins last for this session.'}{' '}
        Your system may request keyring access.
      </p>
      {scope.accessDenied && (
        <p role="status">
          Some browser profiles could not be accessed. Check the system’s profile access
          permissions.
        </p>
      )}
      {scope.profiles.length ? (
        <>
          <select
            aria-label="Source browser profile"
            disabled={busy || !!status}
            value={index}
            onChange={(e) => {
              select(e.target.value)
              approve(false)
            }}
          >
            <option value="">Select a browser profile</option>
            {scope.profiles.map((p) => (
              <option key={p.index} value={p.index}>
                {p.label}
              </option>
            ))}
          </select>
          <label className="cookie-consent">
            <input
              type="checkbox"
              checked={consent}
              disabled={busy || index === '' || !!status}
              onChange={(e) => approve(e.target.checked)}
            />{' '}
            Allow Flowmux to read the selected profile and import cookies matching {scope.host}.
          </label>
          <button
            className="site-apply"
            disabled={busy || !consent || index === '' || !!status}
            onClick={async () => {
              working(true)
              try {
                const result = await call('applyCookies', {
                  token: scope.token,
                  index: Number(index),
                  consent,
                })
                report(
                  `Imported ${result.count} ${result.count === 1 ? 'cookie' : 'cookies'}. Skipped ${result.skipped}.` +
                    (result.count
                      ? ' Reload this page to use the imported cookies. The site may still require sign-in.'
                      : ' No matching cookies were imported. Sign in on this site or try another profile.'),
                )
                allowReload(result.count > 0)
                approve(false)
              } catch (e) {
                report(e.message)
                approve(false)
              } finally {
                working(false)
              }
            }}
          >
            {busy ? 'Importing cookies…' : 'Import cookies'}
          </button>
        </>
      ) : (
        <p>No supported browser profiles found. You can sign in directly on this site.</p>
      )}
      <p role="status">{status}</p>
      {canReload && (
        <button
          disabled={busy}
          onClick={async () => {
            working(true)
            try {
              await call('reload')
              close()
            } catch (e) {
              report(e.message)
            } finally {
              working(false)
            }
          }}
        >
          Reload this page
        </button>
      )}
    </section>
  )
}

export function ElementFeedback({ feedback, call, ui }) {
  const [comment, edit] = useState(feedback?.comment || ''),
    [target, choose] = useState('')
  const [status, report] = useState(''),
    [busy, working] = useState(false)
  useEffect(() => {
    if (feedback) feedback.comment = comment
  }, [feedback, comment])
  const chats = ui.chats.filter((x) => x.w === ui.w && !x.w.ssh)
  const agents = ui.agents.filter((x) => x.t.kind.type === 'terminal' && x.w === ui.w && !x.w.ssh)
  async function deliver(copy) {
    working(true)
    try {
      const agent = agents.find((x) => 'term:' + x.t.id === target)
      if (!copy && !agent && !chats.some((x) => x.t.id === target))
        throw Error('Select a current local agent.')
      if (!copy && agent && !['idle', 'done'].includes(agent.agent.status))
        throw Error('This agent is busy or waiting for approval.')
      const body = await call('feedbackPrompt', { comment })
      if (copy) window.flowmux.copy(body)
      else if (agent) {
        await pasteToAgent(agent.t.id, agent.agent.name, body)
        ui.jump(agent.t.id)
      } else {
        prepareReview(target, body)
        ui.jump(target)
      }
      report(
        copy
          ? 'Request copied'
          : agent
            ? 'Request sent to agent'
            : 'Request added to the chat draft',
      )
    } catch (e) {
      report(e.message)
    } finally {
      working(false)
    }
  }
  return (
    <section aria-label="Element change request" className="site-tools">
      <div className="row">
        <strong className="grow">Request a change</strong>
        <button onClick={() => call('cancelFeedback').catch((e) => report(e.message))}>
          Close
        </button>
      </div>
      {feedback.picking ? (
        <p role="status">
          Select an element with a click or use Tab and Enter. Press Escape to cancel.
        </p>
      ) : (
        <>
          {feedback.error && <p role="alert">{feedback.error}</p>}
          {feedback.image && (
            <>
              <p>
                Review the captured image and page details before sending. The image may contain
                private information.
              </p>
              <img
                src={feedback.image}
                alt="Selected page element"
                style={{ maxWidth: '100%', maxHeight: 100, objectFit: 'contain' }}
              />
              <details>
                <summary>Captured page details</summary>
                <pre style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>
                  {feedback.details}
                </pre>
              </details>
              <label style={{ display: 'block' }}>
                What should change?
                <textarea
                  aria-label="Requested change"
                  value={comment}
                  onChange={(e) => edit(e.target.value)}
                  style={{ width: '100%', boxSizing: 'border-box' }}
                />
              </label>
              <div style={{ display: 'flex', flexWrap: 'wrap', gap: 4 }}>
                <button
                  className="site-apply"
                  disabled={busy || !comment.trim()}
                  onClick={() => deliver(true)}
                >
                  Copy request
                </button>
                <select
                  aria-label="Change request recipient"
                  value={target}
                  onChange={(e) => choose(e.target.value)}
                  style={{ maxWidth: '100%' }}
                >
                  <option value="">Select a local agent</option>
                  {chats.map(({ t }) => (
                    <option key={t.id} value={t.id}>
                      {t.title}
                    </option>
                  ))}
                  {agents.map(({ t, agent }) => (
                    <option key={t.id} value={'term:' + t.id}>
                      {agent.name} · {t.title}
                    </option>
                  ))}
                </select>
                <button
                  disabled={busy || !target || !comment.trim()}
                  onClick={() => deliver(false)}
                >
                  Send to agent
                </button>
              </div>
            </>
          )}
          <button onClick={() => call('pickElement').catch((e) => report(e.message))}>
            Select another element
          </button>
        </>
      )}
      <p role="status">{status}</p>
    </section>
  )
}
