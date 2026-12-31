// SPDX-License-Identifier: GPL-3.0-or-later
import { hasDiagram, inlineDiagram, MarkdownFrame, Preview } from './preview'
import { markdownTags } from './markdown-tags'
import { composing } from '../accelerators.cjs'
import { roleSettings } from './orchestrator'
import { terminalPixels } from '../display.cjs'
import React, { useEffect, useLayoutEffect, useState, useRef } from 'react'
import { lightTheme, palette, zoomSteps, validColor } from './themes'
import { menu as commandMenu, sideQuestion } from '../chat-commands.cjs'
import { ImageDialog, Thumbnail, isImage, encode } from './chat-images'
import { openLocalFile } from './files'
import { showUnderlay } from './underlay'
import { CookieImport, ElementFeedback } from './browser-tools'
import { compatible, maxPromptLength } from '../steer.cjs'
import { otherAgent, switchSettings, sharedHistory, budget } from '../agent-switch.cjs'
import { notice as limitNotice, afterReset } from '../chat-limit.cjs'
import * as composer from '../composer.cjs'
import { Verify } from './verify'
import { ChangedFiles, ChatWork, diffClass, WorkDetail } from './chat-work'
import { Transcript, Outline } from './chat-navigation'
import { turnsOf } from '../chat-navigation.cjs'
import { vectorType } from '../vector.cjs'
import { appendReceipt, matchesReceipt } from '../receipts.cjs'
import {
  account,
  restoreUsage,
  updateWork,
  finishWork,
  matchesWork,
  mergeWork,
  ongoing,
  outputImage,
} from '../transcript-work.cjs'
import { reference, webUrl } from '../github-links.cjs'
import { Icon, Tool } from './icons'
const { service, send } = window.flowmux
const docs = new Map(),
  browserState = new Map(),
  chats = new Map()
let liveIds = new Set()
export function pruneViews(ids) {
  liveIds = ids
  for (const [id, c] of chats) if (!ids.has(id)) c.cancelContinue?.()
  for (const cache of [docs, browserState, chats, reviewDrafts])
    for (const id of cache.keys()) if (!ids.has(id)) cache.delete(id)
}
export const dirty = (id) => docs.get(id)?.dirty
export const editorMounted = (id) => !!docs.get(id)?.deliver
export function editorPreview(id) {
  const view = docs.get(id)
  return view?.visibleLines?.() || view?.lastLines
}
// A draft belongs to the surface even when the review is hidden or moved.
export const reviewDrafts = new Map()
export function insertSnippet(id, text) {
  const c = conversation(id)
  const at = Math.min(c.caret ?? c.draft.length, c.draft.length)
  const prefix = c.draft.slice(0, at)
  const insertion = (prefix && !prefix.endsWith('\n') ? '\n' : '') + text
  const edit = composer.replace(c, at, at, insertion)
  c.caret = edit.caret
  c.restoreCaret = true
  c.recall = null
  viewEvent({ chat: id, ...edit })
}
export function prepareReview(id, body) {
  const c = conversation(id)
  viewEvent({ chat: id, folds: c.folds, draft: [c.draft, body].filter(Boolean).join('\n\n') })
}
export const thread = (id) => chats.get(id)
// The settings a turn goes with. A confirmed elevated access is not one of
// them: a fork or a new conversation asks again, as in GTK.
const settingsOf = (c) => ({
  model: c.model,
  effort: c.effort,
  orchestrator: c.orchestrator,
  speed: c.speed,
  access: c.access,
  plan: c.plan,
})
const elevatedNames = [
  'fullaccess',
  'bypasspermissions',
  'yolo',
  'approveall',
  'allowall',
  'unrestricted',
]
const supportsPlan = (agent) => agent === 'codex' || agent === 'claude'
// GTK's needs_confirmation; the catalog's own mark wins over the name.
function needsConfirmation(c, turn) {
  if (turn.plan || !turn.access || (turn.access === c.allowedAccess && !crossAgent(c, turn))) return false
  const choice = c.catalog?.access?.choices.find((a) => a.id === turn.access)
  return choice
    ? choice.elevated
    : elevatedNames.includes(turn.access.toLowerCase().replace(/[-_ ]/g, ''))
}
const chatAgents = {
  claude: 'Claude Code',
  codex: 'Codex',
  gemini: 'Gemini',
  opencode: 'OpenCode',
  agy: 'Antigravity',
  cline: 'Cline',
}
// The choices a chat's catalog offers, with the ones in effect (GTK's Choices).
function chatOptions(c) {
  const catalog = c.catalog || {}
  const models = catalog.models || []
  const model = models.find((m) => (c.model ? m.id === c.model : m.default)) || null
  const levels = model?.managesEffort
    ? []
    : model?.efforts?.length
      ? model.efforts
      : catalog.efforts || []
  const efforts = levels.map((x) => ({ id: x, label: x, description: '' }))
  const speeds = model?.speeds || []
  const accesses = catalog.access?.choices || []
  const known = (list, id) => (list.some((x) => x.id === id) ? id : null)
  return {
    models,
    model,
    efforts,
    effort: known(efforts, c.effort) ?? known(efforts, model?.effort ?? catalog.effort),
    speeds,
    speed: known(speeds, c.speed) ?? known(speeds, model?.speed),
    accesses,
    access: known(accesses, c.access) ?? known(accesses, catalog.access?.current),
  }
}
// GTK's update_settings_summary: model · effort · speed · access, or Plan.
function settingsSummary(provider, c, options) {
  const label = (list, id) => list.find((x) => x.id === id)?.label
  if (!c.catalog)
    return [provider, c.model || c.currentModel || 'Default', c.effort, c.plan && 'Plan']
      .filter(Boolean)
      .join(' · ')
  const parts = [
    c.orchestrator
      ? c.orchestrator.planner + ' → ' + c.orchestrator.executor
      : options.model?.label,
    label(options.efforts, options.effort),
    label(options.speeds, options.speed),
    c.plan ? 'Plan' : label(options.accesses, options.access),
  ].filter(Boolean)
  return provider + ' · ' + (parts.join(' · ') || 'Settings')
}
function conversation(id) {
  if (!chats.has(id)) chats.set(id, { messages: [], draft: '', tokens: 0, files: [], queue: [] })
  return chats.get(id)
}
const crossAgent = (c, turn) => !!turn.agent && turn.agent !== c.agent
const reviewSwitch = (c, turn) => crossAgent(c, turn) && (!turn.switch || !c.sessionId)
function beginSwitch(c, to, previous, start = c.messages.length) {
  c.switching = { previous, to, start }
  for (const m of c.messages.slice(0, start)) m.agent ??= previous.agent
  Object.assign(c, {
    agent: to, allowedAccess: undefined, sessionId: undefined, ready: false, loading: false,
    catalog: undefined, commands: undefined, currentModel: undefined, context: undefined,
    limit: undefined, loadingStarted: undefined, connectionError: '',
  })
}
function finishSwitch(c, event) {
  const { previous, start } = c.switching
  c.switching = null
  if (event.status === 'done') {
    for (const m of c.messages.slice(0, start)) {
      m.archived = true
      delete m.checkpoint
      delete m.fileSession
    }
    return
  }
  const turn = c.inFlight
  if (c.draft || c.files.length) c.target ??= c.agent
  Object.assign(c, previous, { ready: false, allowedAccess: undefined })
  c.messages.splice(start)
  restoreUsage(c, c.messages)
  c.branchError = (event.error || 'Switch stopped.') + ' Check delivery before sending again.'
  if (!c.draft && !c.files.length && !c.editing && !c.pasting) {
    c.draft = turn.prompt
    c.folds = undefined
    c.files = turn.files || []
    c.target = turn.agent
    c.shared = turn.shared
  } else c.queue.unshift({ ...turn, uncertain: true, warning: c.branchError })
  c.paused = c.queue.length > 0
}
function tokens(count, detail = false) {
  if (count < 1000) return String(count)
  if (count >= 1000000) {
    const millions = (count / 1000000).toFixed(1)
    return (detail ? millions : millions.replace(/\.0$/, '')) + 'M'
  }
  if (!detail) return Math.round(count / 1000) + 'k'
  return (count < 10000 ? (count / 1000).toFixed(1) : Math.floor(count / 1000)) + 'k'
}
function turnTokens(count, direction) {
  if (!Number.isSafeInteger(count) || count < 0) return
  return count.toLocaleString() + ' ' + direction + (count === 1 ? ' token' : ' tokens')
}
function ContextGauge({ chat }) {
  const { used, window } = chat.context
  const fraction = Math.min(1, used / window),
    percent = Math.round(100 * fraction) + '%'
  let title = 'Context: ' + tokens(used) + ' of ' + tokens(window) + ' tokens'
  if (chat.tokens) {
    title +=
      '\nThis chat · ' + tokens(chat.input, true) + ' in · ' + tokens(chat.output, true) + ' out'
    if (Number.isFinite(chat.cost)) title += ' · $' + chat.cost.toFixed(chat.cost < 0.01 ? 4 : 2)
  }
  return (
    <span className="chat-context" title={title} role="img" aria-label={title + ', ' + percent}>
      <svg viewBox="0 0 14 14" aria-hidden="true">
        <circle cx="7" cy="7" r="5.5" opacity=".25" />
        <circle
          cx="7"
          cy="7"
          r="5.5"
          pathLength="1"
          strokeDasharray={fraction + ' 1'}
          transform="rotate(-90 7 7)"
        />
      </svg>
      {percent}
    </span>
  )
}
function durationLabel(seconds) {
  const hours = Math.floor(seconds / 3600),
    minutes = Math.floor(seconds / 60) % 60
  return (
    (hours ? hours + 'h ' : '') + (hours || minutes ? minutes + 'm ' : '') + (seconds % 60) + 's'
  )
}
function TurnTime({ started, elapsed, status, caption, work }) {
  const [expanded, expand] = useState(true)
  const [, tick] = useState(0)
  useEffect(() => {
    if (started == null) return
    const timer = setInterval(() => tick((i) => i + 1), 1000)
    return () => clearInterval(timer)
  }, [started])
  const busy = started != null
  if (!busy && elapsed == null && !work?.length) return null
  const seconds = busy ? Math.floor((performance.now() - started) / 1000) : elapsed
  const time = seconds == null ? '' : durationLabel(seconds)
  if (caption) {
    const label = time ? caption + ' · ' + time : caption
    if (!work?.length) return <small className="chat-turn-time">{label}</small>
    const logs = work.filter(row => row.kind === 'command' || row.failed)
    return <>
      <button className="chat-turn-time" aria-expanded={expanded} title="Toggle all work in this turn"
        onClick={() => expand(!expanded)}>{label}</button>
      {!!logs.length && <details className="turn-logs">
        <summary>Commands and failures · {logs.length}</summary>
        {logs.map((row, i) => <div key={i}>
          <strong>{row.title}</strong>
          <pre>{row.detail}</pre>
        </div>)}
      </details>}
    </>
  }
  const label =
    status === 'idle'
      ? 'Stopped · '
      : status === 'blocked'
        ? 'Failed · '
        : status === 'interrupted'
          ? 'Interrupted · '
          : 'Took '
  return (
    <>
      {busy && <span className="chat-spinner" aria-hidden="true" />}
      <small className="chat-time">
        {busy ? '' : label}
        {time}
      </small>
    </>
  )
}
let publishStatus, clearStatus, sessionChanged
export function onChatStatus(fn, clear, session) {
  publishStatus = fn
  clearStatus = clear
  sessionChanged = session
}
export function viewEvent(event) {
  if (event.chat) {
    const c = conversation(event.chat)
    const session = c.sessionId
    if (event.limit) {
      if (!event.limit.reached || event.limit.reset !== c.limit?.reset) {
        c.cancelContinue?.()
        c.cancelContinue = null
      }
      c.limit = event.limit
    }
    if (event.pulls && c.messages.length && !c.messages.at(-1).own)
      c.messages[c.messages.length - 1] = { ...c.messages.at(-1), pulls: event.pulls }
    if (event.checkpoint) {
      const own = c.messages.findLastIndex((m) => m.own && !m.steered)
      if (own !== -1) {
        c.messages[own].checkpoint = event.checkpoint
        c.messages[own].fileSession = event.fileSession
      }
    }
    if (event.recovery) {
      c.draft = event.recovery.draft
      c.target = event.recovery.target
      c.shared = event.recovery.shared
      c.files = event.recovery.draftFiles || []
      c.recovered = event.recovery.pending.map((prompt, i) => ({
        prompt,
        agent: event.recovery.targets?.[i],
        shared: event.recovery.contexts?.[i] ?? undefined,
        files: event.recovery.pendingFiles?.[i] || [],
      }))
    }
    if (event.reattached) {
      const { rows, started, partial, prompt, sessionId } = event.reattached
      c.loading = false
      c.messages = rows
      restoreUsage(c, rows)
      // Each host snapshot starts its own work counter at zero.
      c.workTurn = 0
      c.sessionId = sessionId
      c.started = performance.now() - Math.max(0, Date.now() - started)
      c.partial = partial
      c.inFlight = { prompt: prompt.body, files: prompt.files || [], agent: event.name }
      const saved = c.recovered?.[0]
      if (saved?.prompt === prompt.body && (!saved.agent || saved.agent === event.name))
        c.inFlight.shared = c.recovered.shift().shared
      if (event.reattached.previous) {
        beginSwitch(c, event.name, event.reattached.previous, rows.length - event.reattached.answers.length - 1)
        Object.assign(c, settingsOf(prompt.switched || {}))
      }
    }
    if (event.preferences) Object.assign(c, event.preferences)
    if (event.commands) c.commands = event.commands
    if (event.catalog) c.catalog = event.catalog
    if (event.automatic) c.messages.push({ body: event.automatic, own: true, automatic: true, at: Date.now() })
    if (event.branch) {
      const { sessionId, rows, question } = event.branch
      c.sessionId = sessionId
      c.messages = rows
      restoreUsage(c, rows)
      if (c.elapsed != null) c.status = 'done'
      if (question) {
        const turn = { ...question, ...event.preferences, agent: c.agent }
        // A fork has its own connection. Leave elevated questions for Send now.
        if (needsConfirmation(c, turn)) c.queue.push(turn)
        else startTurn(event.chat, c, turn)
      }
    }
    if (event.draft !== undefined) {
      c.draft = event.draft
      c.folds = event.folds
    }
    if (event.model) c.currentModel = event.model
    if (event.retry !== undefined) c.retry = event.retry
    if (event.status || event.approval !== undefined) c.retry = null
    if (event.approval !== undefined) c.approval = event.approval
    if (event.receipt) {
      const owner = c.messages.findLast((m) => m.own && !m.steered)
      if (owner) {
        appendReceipt(owner, event.receipt)
        c.workVersion = (c.workVersion || 0) + 1
      }
    }
    if (event.delta) c.partial = (c.partial || '') + event.delta
    if (event.delta || event.text) c.activity = ''
    if (event.activity) c.activity = event.activity
    if (event.work) {
      updateWork(c, event.work)
      c.activity = ''
    }
    if (event.text || event.error) c.partial = ''
    if (event.steerKey !== undefined) c.steerKey = event.steerKey
    // GTK confirms an elevated access for one connection, which has ended.
    if (event.disconnected || event.status === 'working' || event.branch) c.connection = c.connectionError = ''
    if (event.disconnected) c.allowedAccess = undefined
    // Like GTK's ready flag: this chat's agent has connected and not gone since.
    if (event.disconnected || event.branch) c.ready = false
    if (event.status === 'done') c.ready = true
    if (event.connection) {
      c.ready = event.connection === 'connected' || event.connection === 'checked'
      c.connection = event.connection
      c.connectionError = event.connectionError
    }
    const wasRunning = c.started != null
    if (event.status) {
      if (event.status === 'working') {
        c.cancelContinue?.()
        c.cancelContinue = null
        if (!wasRunning) c.turnUsage = c.replyMedia = undefined
        c.started ??= performance.now()
      } else if (c.started != null) {
        c.elapsed = event.elapsed ?? Math.floor((performance.now() - c.started) / 1000)
        c.started = null
      }
      c.status = event.status
      if (c.status !== 'working') {
        finishWork(c, c.status)
        c.approval = null
        c.steerKey = null
        c.activeSettings = null
      }
      c.activity = event.activity || ''
      // A stopped answer keeps what already arrived, and its queue waits for Send now.
      if (c.status === 'blocked' && c.queue.length) c.paused = true
      if (c.status === 'idle') {
        if (c.partial) c.messages.push({ body: c.partial })
        c.partial = ''
        c.paused = c.queue.length > 0
      }
    }
    if (event.sessionId) {
      if (!c.sessionId && !c.messages.length && !event.text && !event.connection) c.loading = true
      c.sessionId = event.sessionId
    }
    if (event.usage || event.context) account(c, event, c.turnUsage)
    if (event.usage) c.turnUsage = event.usage
    if (event.text || event.error)
      c.messages.push({ body: event.text || event.error, error: !!event.error })
    if (wasRunning && c.messages.length) {
      if (event.status === 'done') {
        const last = c.messages.at(-1)
        last.stats = { ...last.stats, elapsed: c.elapsed, usage: c.turnUsage }
      }
      if (event.status === 'blocked' && event.error) c.messages.at(-1).outcome = 'Failed'
      if (event.status === 'idle' && event.activity === 'Stopped')
        c.messages.at(-1).outcome = 'Stopped'
      if (event.status && c.messages.at(-1).outcome) c.messages.at(-1).outcomeSeconds = c.elapsed
    }
    // Never replay a turn after a crash. It may have reached the provider
    // even if its acknowledgement did not make it to the renderer.
    if (event.status && event.status !== 'working') {
      if (c.switching) finishSwitch(c, event)
      c.inFlight = undefined
    }
    if (
      !event.recovery &&
      (event.draft !== undefined || event.status || event.branch?.question || Object.keys(event).length === 1)
    ) {
      const original = c.editing || c.recall || c
      const pending = [
        c.inFlight,
        ...(c.recovered || []),
        ...c.queue.map((t) =>
          t === c.editing?.entry ? { ...t, prompt: composer.expand(c), files: c.files } : t,
        ),
      ].filter((t) => t?.prompt || t?.files?.length)
      // Keep the text fields readable by older versions. Store only profile image IDs.
      const value = { draft: composer.expand(original), pending: pending.map((t) => t.prompt) }
      if (c.target || (c.switching && (value.draft || original.files?.length)))
        value.target = c.target || c.agent
      if (c.shared !== undefined) value.shared = c.shared
      if (pending.some(t => t.agent)) value.targets = pending.map(t => t.agent || c.agent)
      if (pending.some(t => t.shared !== undefined)) value.contexts = pending.map(t => t.shared ?? null)
      if (original.files?.length) value.draftFiles = original.files
      if (pending.some((t) => t.files?.length))
        value.pendingFiles = pending.map((t) => t.files || [])
      const key = JSON.stringify(value)
      if (c.saved !== key) {
        c.saved = key
        send({ op: 'recoverChat', id: event.chat, value })
      }
    }
    // Advance after saving the finished turn, before publishing the chat's status.
    if (event.status === 'done') sendNext(event.chat, c)
    if (event.status && event.status === c.status)
      publishStatus?.(event.chat, event.name || c.agent, event.status, event.error)
    if (c.sessionId !== session) sessionChanged?.()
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
function accessNotice(c) {
  if (c?.queue.length && c.status !== 'working' && reviewSwitch(c, c.queue[0]))
    return 'The queued recipient differs from this chat. Review the switch before sending.'
  if (c?.queue.length && c.status !== 'working' && needsConfirmation(c, c.queue[0]))
    return 'The next message needs full access. Choose Send now to review it.'
}
function queuePaused(c) {
  const head = c?.queue[0]
  return (
    !!head &&
    (head.uncertain ||
      reviewSwitch(c, head) ||
      !!c.paused ||
      !!c.editing ||
      !['working', 'done'].includes(c.status) ||
      needsConfirmation(c, head))
  )
}
function sendNext(id, c) {
  if (
    chats.get(id) !== c ||
    c.status !== 'done' ||
    c.branching ||
    c.steering ||
    !c.queue.length ||
    queuePaused(c)
  )
    return
  sendTurn(id, c, c.queue.shift())
}
function canSteer(c, entry) {
  return (
    !c.switching && !entry.switch && !crossAgent(c, entry) &&
    sideQuestion(entry.prompt, c.agent) === null &&
    c.status === 'working' &&
    !!c.steerKey &&
    !c.steering &&
    !needsConfirmation(c, entry) &&
    compatible(c.activeSettings, entry)
  )
}
async function steer(id, c, entry) {
  // A result may arrive after the status event or a tab switch. Keep the
  // entry in the queue and block automatic dispatch until it is settled.
  const prior = c.messages.at(-1)
  c.steering = entry
  entry.warning = ''
  viewEvent({ chat: id })
  let result
  try {
    result = await service({ op: 'steerChat', id, key: c.steerKey, ...entry })
  } catch (e) {
    result = { status: 'unknown', error: e.message }
  }
  if (chats.get(id) !== c || c.steering !== entry) return
  c.steering = null
  if (result?.status === 'accepted') {
    c.queue = c.queue.filter((item) => item !== entry)
    const at = c.messages.indexOf(prior)
    c.messages.splice(at < 0 ? c.messages.length : at + 1, 0, {
      own: true,
      steered: true,
      at: Date.now(),
      body: entry.prompt,
      files: entry.files,
    })
  } else {
    entry.uncertain = result?.status !== 'rejected'
    entry.warning = entry.uncertain
      ? 'Delivery is unconfirmed. Check the conversation before sending this message again.'
      : result.error
  }
  const next = c.nextSteer
  c.nextSteer = null
  viewEvent({ chat: id })
  if (next && c.queue.includes(next) && !c.editing && canSteer(c, next)) steer(id, c, next)
  else sendNext(id, c)
}
const isClear = (turn) => !turn.files?.length && turn.prompt.trimEnd() === '/clear'
// Start a new conversation in this tab, as GTK's new_conversation does. The draft and the
// rest of the queue go on in it.
async function startOver(id, c) {
  c.branching = true
  viewEvent({ chat: id })
  try {
    const files = [c, ...c.queue].flatMap((entry) => entry.files || [])
    await service({ op: 'newConversation', id, files })
  } finally {
    c.branching = false
    if (chats.get(id) === c) viewEvent({ chat: id })
  }
  if (chats.get(id) !== c) return
  c.cancelContinue?.()
  chats.delete(id)
  const { agent, draft, folds, files, queue, paused, zoom, target, shared } = c
  // The new connection asks again for an elevated access. A catalog still
  // loading (null) belongs to the old conversation; the new one reads its own.
  const next = Object.assign(conversation(id), settingsOf(c), {
    agent, draft, folds, files, queue, paused, zoom, target, shared,
    catalog: c.catalog || undefined, commands: c.commands,
  })
  clearStatus?.(id)
  const [head] = queue
  if (head && !paused && !head.uncertain && !crossAgent(next, head) && !needsConfirmation(next, head))
    sendTurn(id, next, queue.shift())
  else viewEvent({ chat: id })
}
async function sendTurn(id, c, turn, fromCli = false) {
  if (crossAgent(c, turn)) {
    if (reviewSwitch(c, turn) || turn.shared?.length > budget(turn.prompt) ||
        c.messages.some(m => m.work?.some(ongoing))) {
      c.paused = true
      c.queue.unshift(turn)
      c.branchError = turn.shared?.length > budget(turn.prompt)
        ? 'Shorten the queued message to fit its shared context.'
        : 'Review the switch and wait for background work to finish.'
      viewEvent({ chat: id })
      return
    }
    return startTurn(id, c, turn, fromCli)
  }
  // The agent's own /clear would leave this transcript in place.
  if (isClear(turn))
    return startOver(id, c).catch((e) => {
      c.branchError = e.message
      viewEvent({ chat: id })
      if (fromCli) throw e
    })
  const question = sideQuestion(turn.prompt, c.agent)
  if (question === null) return startTurn(id, c, turn, fromCli)
  c.branching = true
  c.branchError = ''
  viewEvent({ chat: id })
  try {
    if (!question) throw Error('Add a question after the command to open a side conversation.')
    const { model, effort, speed, access, plan, orchestrator } = turn
    await service({
      op: 'forkChat',
      id,
      sessionId: c.sessionId,
      question: { prompt: question, files: turn.files },
      preferences: { model, effort, speed, access, plan, orchestrator },
    })
  } catch (e) {
    c.branchError = e.message
    if (fromCli) throw e
    if (!c.draft && !c.files.length && !c.editing) {
      c.draft = turn.prompt
      c.files = turn.files
    } else c.queue.unshift({ ...turn, uncertain: true })
  } finally {
    c.branching = false
    if (chats.get(id) === c) {
      viewEvent({ chat: id })
      if (!c.branchError) sendNext(id, c)
    }
  }
}
function startTurn(id, c, turn, fromCli = false) {
  const resume = c.sessionId
  let switched, switchContext
  if (crossAgent(c, turn)) {
    const { text, ...counts } = sharedHistory(c, turn.prompt, turn.shared)
    switchContext = text
    switched = { from: c.agent, ...counts, shared: !!text }
    if (c.draft || c.files.length) c.target ??= c.agent
    beginSwitch(c, turn.agent, {
      agent: c.agent, sessionId: resume, catalog: c.catalog || undefined, commands: c.commands,
      currentModel: c.currentModel, limit: c.limit, ...settingsOf(c),
    })
    Object.assign(c, settingsOf(turn))
  }
  c.inFlight = turn
  const { model, effort, speed, access, plan, orchestrator } = turn
  c.activeSettings = { model, effort, speed, access, plan, orchestrator }
  c.steerKey = null
  c.messages.push({ body: turn.prompt, own: true, files: turn.files, at: Date.now(), switched })
  viewEvent({ chat: id, status: 'working' })
  return service({
    op: 'chat',
    id,
    agent: turn.agent,
    switched,
    switchContext,
    ...c.activeSettings,
    prompt: turn.prompt,
    files: turn.files,
    resume,
  }).catch((e) => {
    if (chats.get(id) === c && c.inFlight === turn)
      viewEvent({ chat: id, status: 'blocked', error: e.message })
    if (fromCli) throw e
    if (switched) return
    if (chats.get(id) !== c) return
    if (!c.draft && !c.files.length && !c.editing && !c.pasting) {
      c.files = turn.files
      viewEvent({ chat: id, draft: turn.prompt })
    }
  })
}
// `flowmux chat …` from the CLI, with GTK's reply shapes. Messages go through
// the visible chat, as its Send button would. The CLI cannot answer prompts.
export const chatLabels = {
  codex: 'Codex',
  claude: 'Claude',
  gemini: 'Gemini',
  opencode: 'OpenCode',
  agy: 'Antigravity',
  cline: 'Cline',
}
const retries = {
  reconnecting: {
    label: 'Reconnecting…',
    notice: 'The agent lost its connection and is retrying. Check your network or proxy.',
  },
  retrying: { label: 'Retrying…', notice: 'The agent is retrying this request.' },
}
function connectChat(id, c) {
  viewEvent({ chat: id, connection: 'connecting' })
  return service({
    op: 'chat',
    id,
    ...settingsOf(c),
    connectOnly: true,
    prompt: '',
    resume: c.sessionId,
  }).catch((e) => {
    if (chats.get(id) === c)
      viewEvent({ chat: id, connection: 'error', connectionError: e.message })
  })
}
// Connects an offline chat for the CLI, within the time its request may take.
async function awaitConnection(id, c) {
  if (c.connection !== 'connecting') connectChat(id, c)
  const deadline = Date.now() + 25000
  while (chats.get(id) === c && c.connection === 'connecting') {
    if (Date.now() > deadline)
      throw Error('The chat is still connecting; send again when its state is ready.')
    await new Promise((resolve) => setTimeout(resolve, 50))
  }
  if (chats.get(id) !== c) throw Error('Chat closed')
  // Another command's message can already be running.
  if (c.status !== 'working' && !c.ready)
    throw Error('The chat could not connect. ' + (c.connectionError || 'Open its tab for details.'))
}
function chatControlState(c) {
  if (c?.loading || c?.connection === 'connecting') return 'loading'
  if (c?.status !== 'working') return c?.ready ? 'ready' : 'offline'
  if (c.activity === 'Stopping…') return 'stopping'
  return c.approval ? 'waiting_input' : 'working'
}
function chatTurns(c, last) {
  const turns = []
  for (const m of c?.messages || []) {
    if (m.own && !m.steered)
      turns.push({ prompt: m.body, steered: [], answer: [], waiting_for: [], status: 'Completed' })
    else if (!turns.length) continue
    else if (m.own) turns.at(-1).steered.push(m.body)
    else {
      const turn = turns.at(-1)
      if (m.error) turn.detail = m.body
      else turn.answer.push(m.body)
    }
    // Stop can arrive before the agent produces its first message.
    if (m.outcome) turns.at(-1).status = m.outcome
  }
  const running = turns.at(-1)
  if (running && c.status === 'working') {
    running.status = null
    if (c.partial) running.answer.push(c.partial)
    if (c.approval) running.waiting_for = [c.approval.title || 'Approval']
  }
  return turns
    .slice(-Math.max(1, last))
    .map((t) => ({ ...t, answer: t.answer.join('\n\n'), detail: t.detail ?? null }))
}
const leaves = (n) => (n.kind === 'leaf' ? [n] : [...leaves(n.first), ...leaves(n.second)])
export async function openChat(options) {
  const id = await service({ op: 'openChat', ...options })
  // Electron can deliver the invoke reply before the host's layout event.
  for (let i = 0; i < 100 && !liveIds.has(id); i++)
    await new Promise((resolve) => setTimeout(resolve, 50))
  if (!liveIds.has(id)) throw Error('The chat tab could not be opened.')
  return id
}
// Background tabs may never mount a Chat view. Share its pending read with CLI callers.
function loadTranscript(id, c) {
  if (!c.loading || !c.sessionId) return
  if (c.loadingStarted) return c.loadingStarted
  const { sessionId } = c
  c.loadingStarted = service({ op: 'transcript', id, sessionId })
    .then((rows) => {
      if (chats.get(id) !== c || c.sessionId !== sessionId) return
      if (!c.messages.length && Array.isArray(rows)) {
        c.messages = rows
        restoreUsage(c, rows)
        if (c.elapsed != null) c.status = 'done'
        const last = rows.at(-1)
        if (last?.outcome && last.outcomeSeconds != null) {
          c.elapsed = last.outcomeSeconds
          c.status =
            last.outcome === 'Stopped'
              ? 'idle'
              : last.outcome === 'Interrupted'
                ? 'interrupted'
                : 'blocked'
        }
        if (rows.some((row) => row.checkpoint)) {
          service({ op: 'transcriptWork', id, sessionId })
            .then((restored) => {
              if (
                !restored?.length ||
                chats.get(id) !== c ||
                c.sessionId !== sessionId ||
                c.messages !== rows
              )
                return
              mergeWork(c, restored)
              viewEvent({ chat: id })
            })
            .catch(() => {})
        }
      }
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
  return c.loadingStarted
}
export async function controlChat(q, layout) {
  const spaces = layout()?.spaces || []
  const tabs = spaces.flatMap((w) =>
    leaves(w.root).flatMap((p) =>
      p.content.surfaces.filter((t) => t.kind.type === 'chat').map((t) => ({ w, p, t })),
    ),
  )
  const entry = ({ w, p, t }) => {
    const c = chats.get(t.id)
    return {
      surface: t.id,
      pane: p.id,
      workspace: w.id,
      history: t.id,
      agent: chatLabels[t.kind.agent] || t.kind.agent,
      cwd: t.kind.cwd ?? null,
      state: chatControlState(c),
      queued: c?.queue.length || 0,
      queue_paused: queuePaused(c),
      notice: c?.connectionError || c?.branchError || accessNotice(c) || retries[c?.retry]?.notice || null,
      context: c?.context ? { used: c.context.used, window: c.context.window } : null,
    }
  }
  const target = () => {
    const { pane, surface } = q.target || {}
    let id = surface
    if (!id && pane) {
      const owner = spaces.flatMap((w) => leaves(w.root)).find((p) => p.id === pane)
      id = owner?.content.active
      if (!tabs.some(({ t }) => t.id === id))
        throw Error('pane ' + pane + ' has no active chat tab')
    }
    if (!id) throw Error('Name a chat tab with --surface or --pane.')
    const found = tabs.find(({ t }) => t.id === id)
    if (!found) throw Error('chat tab not found: ' + id)
    if (pane && found.p.id !== pane) throw Error('chat tab ' + id + ' is not in pane ' + pane)
    return found
  }
  const restoredTarget = async () => {
    const found = target()
    const { id } = found.t
    const c = chats.get(id)
    if (c?.loading) {
      await loadTranscript(id, c)
      if (chats.get(id) !== c || !liveIds.has(id)) throw Error('Chat closed')
    }
    return found
  }
  switch (q.op) {
    case 'list':
      return tabs.filter(({ w }) => !q.workspace || w.id === q.workspace).map(entry)
    case 'status': {
      const found = await restoredTarget()
      return { ...entry(found), last_turn: chatTurns(chats.get(found.t.id), 1).pop() ?? null }
    }
    case 'read': {
      const found = await restoredTarget()
      const c = chats.get(found.t.id)
      return { surface: found.t.id, state: chatControlState(c), turns: chatTurns(c, q.turns) }
    }
    case 'send': {
      const { t } = await restoredTarget()
      const c = conversation(t.id)
      if (c.switching && c.switching.to !== t.kind.agent) throw Error('Wait for the agent switch.')
      c.agent = t.kind.agent
      const text = typeof q.text === 'string' ? q.text : ''
      if (!text.trim()) throw Error('The message is empty.')
      if (new Blob([text]).size > 128 * 1024)
        throw Error('The message is too long. Limit messages to 128 KiB.')
      const prepare = () => {
        if (c.loading || c.branching || c.editing || c.steering)
          throw Error('The chat is ' + (c.loading ? 'loading' : 'busy') + ', not ready.')
        if (c.queue.length >= 32) throw Error('The message queue is full.')
        const turn = { prompt: text, files: [], agent: c.agent, ...settingsOf(c) }
        if (turn.plan && !supportsPlan(t.kind.agent))
          throw Error('Turn off Plan in the chat tab and review Access before sending.')
        if (needsConfirmation(c, turn))
          throw Error("Allow this chat's access in its tab before sending to it.")
        return turn
      }
      let turn = prepare()
      if (c.status !== 'working' && !c.ready) {
        await awaitConnection(t.id, c)
        // Connecting reports the agent's access modes, and the user can change settings meanwhile.
        turn = prepare()
      }
      // As from the composer, a message does not wait behind a paused queue.
      if (c.status === 'working' || (c.queue.length && !queuePaused(c))) {
        c.queue.push(turn)
        viewEvent({ chat: t.id })
        return { surface: t.id, result: 'queued' }
      }
      await sendTurn(t.id, c, turn, true)
      return { surface: t.id, result: 'sent' }
    }
    case 'stop': {
      const { t } = target()
      if (chats.get(t.id)?.status !== 'working') throw Error('No turn is running.')
      await service({ op: 'stopChat', id: t.id })
      return { surface: t.id, result: 'stopping' }
    }
    case 'end': {
      const { t } = target()
      await service({ op: 'endChat', id: t.id })
      const c = chats.get(t.id)
      if (c) viewEvent({ chat: t.id, disconnected: true })
      return { surface: t.id, result: 'ending' }
    }
    case 'resolve': {
      const found = tabs.find(({ t }) => t.id === q.history)
      if (!found) throw Error('This window does not show that chat.')
      return { pane: found.p.id, surface: found.t.id, workspace: found.w.id }
    }
    case 'new': {
      const key = Object.keys(chatLabels).find(
        (k) =>
          k === String(q.agent).toLowerCase() ||
          chatLabels[k].toLowerCase() === String(q.agent).toLowerCase(),
      )
      if (!key) throw Error('unknown chat agent: ' + q.agent)
      const w = spaces.find((s) => leaves(s.root).some((p) => p.id === q.pane))
      if (!w) throw Error('pane not found: ' + q.pane)
      if (w.ssh) throw Error('Chats open in local panes only.')
      if (!(await service({ op: 'chatAgents' })).includes(chatLabels[key]))
        throw Error(chatLabels[key] + ' is not installed or does not support chat on this machine.')
      const surface = await openChat({ pane: q.pane, agent: key, cwd: q.cwd })
      const created = (await controlChat({ op: 'list' }, layout)).find((c) => c.surface === surface)
      if (created) return created
      throw Error('The chat tab could not be opened.')
    }
  }
  throw Error('Unsupported chat request')
}
let markdown
const revealLines = new Map()
function fileLink(name, html) {
  if (!name || /^(?:[a-z][\w+.-]*:(?![0-9])|#|\/\/)/i.test(name) && !/^[a-z]:[\\/]/i.test(name))
    return html || '<span>'
  const target = markdown.utils.escapeHtml(name)
  const link = '<span class="chat-link" role="link" tabindex="0" data-file="' + target + '" title="' + target + '">'
  return html ? link + html + '</span>' : link
}
function renderAnswer(text, streaming) {
  if (!markdown) {
    const MarkdownIt = require('markdown-it')
    markdown = new MarkdownIt({ html: false, breaks: true, linkify: true })
    require('../chat-math.cjs').install(markdown)
    require('../chat-partial.cjs').install(markdown)
    const { install, filePath, possibleFile, spacedCode } = require('../chat-links.cjs')
    markdown.renderer.rules.image = (tokens, i) => {
      const escape = markdown.utils.escapeHtml
      const alt = escape(tokens[i].content || 'Media')
      let name
      try { name = filePath(tokens[i].attrGet('src')) } catch { return alt }
      if (!name.startsWith('flowmux-image:') && /^(?:[a-z][\w+.-]*:|\/\/)/i.test(name)) {
        // A remote image is never loaded, but its address can be opened.
        const url = webUrl(name)
        if (!url || tokens.slice(0, i).findLast((t) => /^link_/.test(t.type))?.type === 'link_open') return alt
        return '<span class="chat-link" role="link" tabindex="0" data-url="' + escape(url) + '" title="' +
          escape(url) + '">' + alt + '</span>'
      }
      return '<span class="chat-media" data-media="' + escape(name) + '">' + alt + '</span>'
    }
    markdown.linkify.set({ fuzzyLink: false, fuzzyEmail: false })
    install(markdown)
    markdown.inline.ruler.before('html_inline', 'chat_tags', markdownTags)
    markdown.options.highlight = (text, language) => {
      if (!/^(diff|patch)$/i.test(language)) {
        if (!language || text.length > 128 * 1024) return ''
        const hljs = require('highlight.js/lib/common')
        if (!hljs.getLanguage(language)) return ''
        return hljs.highlight(text, { language, ignoreIllegals: true }).value
      }
      const lines = text.split(/(?<=\n)/).map((line) =>
        '<span class="' + (diffClass(line) || '') + '">' + markdown.utils.escapeHtml(line) + '</span>',
      )
      return '<pre><code class="chat-diff">' + lines.join('') + '</code></pre>'
    }
    const inline = markdown.renderer.rules.code_inline
    markdown.renderer.rules.code_inline = (tokens, i, ...rest) => {
      const html = inline(tokens, i, ...rest)
      const name = tokens[i].content
      if (spacedCode(name)) return possibleFile(markdown, name, html)
      return tokens[i - 1]?.type !== 'link_open' && /^(?:[.\w@-]+[\\/])*[^\s<>]+\.[\w-]+(?:(?:#L|:)\d+(?::\d+)?)?$/u.test(name)
        ? fileLink(name, html) : html
    }
    markdown.renderer.rules.link_open = (tokens, i) => {
      const url = webUrl(tokens[i].attrGet('href'))
      if (!url) {
        try { return fileLink(filePath(tokens[i].attrGet('href'))) }
        catch { return '<span>' }
      }
      const escape = markdown.utils.escapeHtml
      return (
        '<span class="chat-link" role="link" tabindex="0" data-url="' +
        escape(url) +
        '" title="' +
        escape(reference(url)?.short || url) +
        '">'
      )
    }
    markdown.renderer.rules.link_close = () => '</span>'
  }
  return markdown.render(streaming ? require('../chat-partial.cjs').settled(text) : text, { streaming })
}
function PullItem({ url, tab }) {
  const ref = reference(url)
  const [title, setTitle] = useState('')
  useEffect(() => {
    if (!reference(url)?.pull) return
    let active = true
    service({ op: 'describeGitHub', id: tab, url })
      .then((text) => {
        if (active && text) setTitle(text)
      })
      .catch(() => {})
    return () => {
      active = false
    }
  }, [tab, url])
  if (!ref?.pull) return null
  return (
    <button className="chat-pr" data-url={url} title={url}>
      {title || ref.short}
    </button>
  )
}
// Files already found, so that a streaming reply does not lose its links on each delta.
function linkFiles(root, tab) {
  const nodes = Array.from(root.querySelectorAll('[data-path]')).filter(node => !node.closest('.chat-link'))
  if (!nodes.length) return
  const foundPaths = (conversation(tab).foundPaths ??= new Set())
  const link = () => nodes.filter(node => {
    if (!foundPaths.has(node.dataset.path)) return true
    node.className = 'chat-link'
    node.setAttribute('role', 'link')
    node.tabIndex = 0
    node.title = node.dataset.file = node.dataset.path
    return false
  })
  const paths = [...new Set(link().map(node => node.dataset.path))]
  if (paths.length)
    service({ op: 'chatPaths', id: tab, paths }).then(found => {
      found.forEach(path => foundPaths.add(path))
      link()
    }).catch(() => {})
}
// Updating turn controls must not replace the Markdown subtree and its
// per-block copy buttons when a streaming reply becomes the final answer.
const ReplyBody = React.memo(function ReplyBody({ body, tab, streaming }) {
  const ref = useRef()
  const [preview, show] = useState(null)
  const [media, enlarge] = useState(null)
  const html = React.useMemo(() => renderAnswer(body, streaming), [body, streaming])
  useLayoutEffect(() => {
    const buttons = []
    const diagrams = []
    for (const block of ref.current.querySelectorAll('pre > code')) {
      const button = block.ownerDocument.createElement('button')
      button.className = 'code-copy'
      button.textContent = 'Copy code'
      button.onclick = () => window.flowmux.copy(block.textContent)
      block.before(button)
      buttons.push(button)
      const wrap = button.cloneNode()
      wrap.className = 'code-wrap'
      wrap.textContent = 'Wrap'
      wrap.setAttribute('aria-pressed', 'false')
      wrap.onclick = () => wrap.setAttribute('aria-pressed', String(block.classList.toggle('wrap-lines')))
      block.before(wrap)
      buttons.push(wrap)
      const language = block.className.match(/language-(mermaid|html|svg)\b/i)?.[1]?.toLowerCase()
      if (language) {
        const view = button.cloneNode()
        view.textContent = language === 'mermaid' ? 'View text' : 'Preview'
        view.onclick = () => show({ language, source: block.textContent })
        block.before(view)
        buttons.push(view)
        if (language === 'mermaid') {
          block.dataset.pending = ''
          diagrams.push(block)
        }
      }
    }
    linkFiles(ref.current, tab)
    const nodes = Array.from(ref.current.querySelectorAll('[data-media]'))
    const diagramsInFlight = []
    let disposed = false
    // Images of the reply in progress. Each delta, and then the finished reply, replaces its Markdown.
    const loaded = (conversation(tab).replyMedia ??= new Map())
    const showMedia = (node, el) => {
      if (el.tagName === 'IMG') {
        node.tabIndex = 0
        node.setAttribute('role', 'button')
        node.onclick = () => enlarge({ images: nodes.filter(n => n.querySelector('img')), node })
        node.onkeydown = e => { if (e.key === 'Enter') node.click() }
      }
      node.replaceChildren(el)
    }
    const observer = new IntersectionObserver(entries => {
      for (const entry of entries) {
        if (!entry.isIntersecting) continue
        const node = entry.target
        observer.unobserve(node)
        if (node.tagName === 'PRE') {
          diagramsInFlight.push(inlineDiagram(node.querySelector('code')))
          continue
        }
        const path = node.dataset.media
        service({ op: 'chatMedia', id: tab, path }).then(async src => {
          if (disposed && !streaming) return
          const video = src.startsWith('data:video/')
          const el = node.ownerDocument.createElement(video ? 'video' : 'img')
          el.src = src
          el.alt = node.textContent
          if (video) el.controls = true
          else await el.decode()
          if (streaming) loaded.set(path, el)
          if (!disposed) showMedia(node, el)
        }).catch(e => { node.title = e.message })
      }
    })
    for (const node of nodes) {
      const el = loaded.get(node.dataset.media)
      if (el && !el.isConnected) showMedia(node, el)
      else observer.observe(node)
      if (!streaming) loaded.delete(node.dataset.media)
    }
    for (const block of diagrams) {
      if (streaming && block.hasAttribute('data-open')) continue
      // The next delta can replace this block before the observer reports it.
      if (streaming || hasDiagram(block)) diagramsInFlight.push(inlineDiagram(block))
      // The code itself is hidden until the diagram is drawn.
      else observer.observe(block.parentElement)
    }
    return () => {
      disposed = true
      observer.disconnect()
      diagramsInFlight.forEach(stop => stop())
      buttons.forEach(button => button.remove())
    }
  }, [html, tab, streaming])
  const content = React.useMemo(() => ({ __html: html }), [html])
  return <>
    <div ref={ref} className="chat-md" dangerouslySetInnerHTML={content} />
    {media && <ImageDialog src={media.node.querySelector('img')?.src} alt={media.node.querySelector('img')?.alt}
      step={media.images.length > 1 && (by => enlarge({ ...media, node: media.images[
        (media.images.indexOf(media.node) + by + media.images.length) % media.images.length] }))}
      copy={() => service({ op: 'chatMedia', id: tab, path: media.node.dataset.media, copy: true })}
      close={() => enlarge(null)} />}
    {preview && <Preview {...preview} id={tab} close={() => show(null)} />}
  </>
})
function answerBody(body, tab, streaming) {
  // Bound each parser pass, preserving whole paragraphs when possible.
  if (!body) return body
  if (body.length <= 1024 * 1024) return <ReplyBody tab={tab} body={body} streaming={streaming} />
  const parts = []
  for (let i = 0; i < body.length;) {
    let end = Math.min(body.length, i + 1024 * 1024)
    if (end < body.length) {
      const paragraph = body.lastIndexOf('\n\n', end - 2)
      if (paragraph > i + 512 * 1024) end = paragraph + 2
      if (/[\uD800-\uDBFF]/.test(body[end - 1])) end--
    }
    parts.push(<ReplyBody tab={tab} key={i} body={body.slice(i, end)} streaming={streaming} />)
    i = end
  }
  return parts
}
// Its time today, otherwise its date as well.
function sentLabel(at) {
  const date = new Date(at)
  const today = date.toDateString() === new Date().toDateString()
  return date.toLocaleString([], {
    ...(today ? {} : { month: 'short', day: 'numeric' }), hour: '2-digit', minute: '2-digit', hourCycle: 'h23',
  })
}
const Message = React.memo(function Message({ message: m, fork, rewind, tab, final, searching }) {
  const [expanded, expand] = useState(false)
  const image = !m.own && !m.error && outputImage(m.body)
  const preview = React.useMemo(() => {
    if (!m.own || m.body.startsWith('/')) return
    const chars = Array.from(m.body.slice(0, 2402))
    const lines = chars.slice(0, 1200).join('').split('\n')
    if (chars.length > 1200 || lines.length > 12 && (lines.length > 13 || lines.at(-1)))
      return lines.slice(0, 12).join('\n') + '…'
  }, [m.own, m.body])
  return (
    <div
      className={'chat-message ' + (m.own ? 'question' : m.error ? 'reply warning' : 'reply')}
      data-final={final && !m.outcome ? '' : undefined}
      data-image={image ? '' : undefined}
    >
      {rewind && <Tool name="reset" label="Rewind to this message" run={rewind} />}
      {fork && <Tool name="branch" label="Fork from here" run={() => fork(m.checkpoint)} />}
      <Tool
        name="copy"
        label={image ? 'Copy image' : final ? 'Copy response' : 'Copy message'}
        run={e => {
          if (!image) return window.flowmux.copy(m.body)
          const button = e.currentTarget
          service({ op: 'chatMedia', id: tab, path: image.path, copy: true })
            .catch(err => { button.title = err.message })
        }}
      />
      {m.error || (m.own && m.body.startsWith('/')) ? m.body :
        answerBody(preview && !expanded && !searching ? preview : m.body, tab)}
      {preview && !searching && <button className="fold-question" aria-expanded={expanded}
        onClick={e => {
          const bubble = e.currentTarget.parentElement
          expand(!expanded)
          requestAnimationFrame(() => bubble.scrollIntoView({ block: 'nearest' }))
        }}>{expanded ? 'Show less' : 'Show full message'}</button>}
      {Array.isArray(m.pulls) && m.pulls.length > 0 && (
        <details className="chat-pulls" open>
          <summary>Pull requests · {m.pulls.length}</summary>
          {m.pulls.map((url) => (
            <PullItem key={url} tab={tab} url={url} />
          ))}
        </details>
      )}
      {!!m.files?.length && (
        <div className="attached-images">
          {m.files.map((image, i) => (
            <Thumbnail key={image + i} tab={tab} image={image} open />
          ))}
        </div>
      )}
      {m.own && Number.isFinite(m.at) &&
        <time title={new Date(m.at).toLocaleString()} data-label={sentLabel(m.at)} />}
    </div>
  )
})
function Receipt({ entry }) {
  return (
    <section className="chat-receipt" aria-label={entry.title}>
      <strong>{entry.title}</strong>
      {entry.detail && <WorkDetail text={entry.detail} diff={entry.diff} dir="ltr" tabIndex={0} />}
      {entry.questions?.map((q, i) => (
        <div key={i}>
          {q.title}
          {q.answer && <div>{q.answer}</div>}
        </div>
      ))}
      <span>{entry.label}</span>
    </section>
  )
}
// Keep answers, including masked fields, only for the lifetime of this request.
const approvalDrafts = new WeakMap()
function Approval({ id, request }) {
  const [pending, setPending] = useState(false)
  const [error, fail] = useState('')
  const questions = request.questions || []
  const [fields, setFields] = useState(() =>
    approvalDrafts.get(request) || questions.map(() => ({ value: '', checked: [] })),
  )
  function change(i, value, checked) {
    const next = fields.with(i, { value, checked })
    approvalDrafts.set(request, next)
    setFields(next)
  }
  async function answer(label) {
    if (pending) return
    const answers = fields.map((field) => field.value)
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
      approvalDrafts.delete(request)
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
          <WorkDetail text={request.detail} diff={request.diff} dir="ltr" tabIndex={0} />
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
                checked={!!fields[i].checked[j]}
                onChange={(e) => {
                  const boxes = e.currentTarget.closest('fieldset').querySelectorAll('label input')
                  change(
                    i,
                    question.options
                      .filter((_, idx) => boxes[idx].checked)
                      .map((o) => o.label)
                      .join(', '),
                    Array.from(boxes, (box) => box.checked),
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
            value={fields[i].value}
            autoComplete="off"
            maxLength={16384}
            onChange={(e) => change(i, e.target.value, [])}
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
function transcriptSelection(root) {
  const selection = root.ownerDocument.getSelection()
  if (
    !selection ||
    selection.isCollapsed ||
    !root.contains(selection.anchorNode) ||
    !root.contains(selection.focusNode)
  )
    return ''
  const text = selection.toString()
  return text.trim() ? text : ''
}
export function Chat({ tab, pane, ui }) {
  const { id, kind } = tab
  useView(id)
  const c = conversation(id)
  const partial = React.useMemo(() => answerBody(c.partial, id, true), [c.partial, id])
  const busy = c.status === 'working'
  const stop = () => service({ op: 'stopChat', id })
  const warning = c.queue.find((entry) => entry.warning)?.warning || accessNotice(c)
  useEffect(() => {
    loadTranscript(id, c)
  }, [id, c, c.sessionId, c.loading])
  const input = useRef()
  useLayoutEffect(() => {
    if (!c.restoreCaret || !input.current) return
    c.restoreCaret = false
    input.current.focus()
    input.current.setSelectionRange(c.caret, c.caret)
  })
  const findField = useRef()
  const [find, setFind] = useState(null),
    [match, selectMatch] = useState(0)
  const [verifyQuestion, setVerifyQuestion] = useState(null)
  const [open, setOpen] = useState(false),
    [error, fail] = useState('')
  const forking = c.branching
  const preferences = () => settingsOf(c)
  // GTK's authorize: an elevated access is allowed once per connection.
  const authorize = (run) => {
    const access = c.access
    ui.confirm(
      'Allow full access?',
      'This agent can run with broader permissions in this chat. The choice resets when the connection ends.',
      () => {
        if (chats.get(id) !== c || c.access !== access) return
        c.allowedAccess = access
        run()
      },
      'Allow for this chat',
    )
  }
  const navigation = useRef()
  const turns = React.useMemo(
    () => turnsOf(c.messages, c.status, c.approval),
    [c.messages, c.messages.length, c.messages[0], c.messages.at(-1), c.status, c.approval],
  )
  const query = find?.toLowerCase()
  let totalMatches = 0
  const matches = []
  if (query)
    c.messages.forEach((m, i) => {
      const body = m.body.toLowerCase()
      let count = 0
      for (let at = body.indexOf(query); at >= 0; at = body.indexOf(query, at + query.length)) count++
      if (!count && (m.work?.some(row => matchesWork(row, query)) ||
          m.receipts?.some(entry => matchesReceipt(entry, query)))) count++
      if (count) matches.push({ i, start: totalMatches })
      totalMatches += count
    })
  const position = totalMatches ? ((match % totalMatches) + totalMatches) % totalMatches : 0
  const hit = matches.findLast(row => row.start <= position)
  const redraw = () => viewEvent({ chat: id })
  const draft = (value, folds) => viewEvent({ chat: id, draft: value, folds })
  const peers = composer.peers(ui.recipients, id, ui.teamTasks.agents)
  const jobs = ui.teamTasks.jobs.filter((j) => j.source === id)
  let tasks, addressError
  if (!c.editing && c.draft.includes('@')) {
    try {
      // A pasted log may contain someone else's mention. Do not silently
      // forward hidden lines or split them into extra Team assignments.
      tasks = composer.assignments(c.draft, peers, ui.w.team)
      if (tasks.size && c.folds?.length) {
        const expanded = composer.assignments(composer.expand(c), peers, ui.w.team)
        if (expanded.size !== tasks.size || [...expanded.keys()].some((peer) => !tasks.has(peer)))
          throw Error('Expand the pasted text to review all recipients before assigning.')
        tasks = expanded
      }
    } catch (e) {
      addressError = e.message
    }
  }
  function editText({ draft: value, folds, caret }, menu = false) {
    c.recall = null
    replaceDraft(value, caret, menu, folds)
  }
  function clipboard(e) {
    if (!c.folds?.length) return
    const { selectionStart: start, selectionEnd: end } = e.target
    if (start === end) return
    e.preventDefault()
    e.clipboardData.setData('text/plain', composer.expand(c, start, end))
    if (e.type === 'cut') editText(composer.replace(c, start, end, ''))
  }
  c.agent = c.switching?.to || kind.agent
  const size = c.zoom || 100
  const provider = chatAgents[c.agent] || c.agent
  const target = c.editing?.entry.agent || c.target || c.agent
  const switching = target !== c.agent && !c.editing
  const mapped = switching && switchSettings(c, target)
  const promptLength = switching ? composer.expand(c).length : 0
  const shared = React.useMemo(() => switching && sharedHistory(c, composer.expand(c), c.shared),
    [switching, turns, promptLength, c.shared])
  const segmentStart = React.useMemo(() => c.switching?.start ?? c.messages.findLastIndex(m => m.archived) + 1,
    [c.messages, c.switching])
  const command = !switching && open && commandMenu(c.draft, c.commands || c.catalog?.commands, provider, c.agent, c.catalog === null)
  const [caret, setCaret] = useState(null)
  const at = caret ?? c.draft.length
  const mention =
    open && at >= 0 && (at === c.draft.length || /\s/.test(c.draft[at]))
      ? c.draft.slice(0, at).match(/(?:^|\s)@([^\s@]*)$/)?.[1]
      : undefined
  const [result, setResult] = useState(null),
    [selected, choose] = useState(0)
  useEffect(() => {
    setResult(null)
    if (typeof mention !== 'string') return
    let active = true
    const timer = setTimeout(
      () =>
        service({ op: 'mentions', id, query: mention })
          .then((list) => {
            if (active) setResult({ id, mention, list })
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
  useLayoutEffect(() => choose(0), [mention, id, command?.needle])
  const paths = result?.id === id && result.mention === mention ? result.list : []
  const agents =
    typeof mention === 'string'
      ? peers.filter((a) => a.name.includes(mention.toLowerCase())).slice(0, 8)
      : []
  const choices = command ? command.entries : [...agents, ...paths]
  function chooseEntry(entry, complete) {
    if (!entry) return
    if (!command) return insertMention(entry.name || entry)
    const prompt = '/' + entry.name
    if (complete || entry.hint) {
      replaceDraft(prompt + ' ', prompt.length + 1, !!entry.hint)
    } else {
      draft(prompt)
      setOpen(false)
      submit()
      focus()
    }
  }
  function replaceDraft(value, offset, showMenu, folds) {
    c.caret = offset
    c.restoreCaret = true
    setCaret(offset)
    setOpen(showMenu)
    draft(value, folds)
  }
  const insertMention = (name) => {
    if (name === undefined) return
    const folder = name.endsWith('/')
    editText(
      composer.replace(c, at - mention.length - 1, at, '@' + name + (folder ? '' : ' ')),
      folder,
    )
  }
  const focus = () => input.current?.focus()
  function selectAgent(agent) {
    c.target = agent === c.agent ? undefined : agent
    c.shared = undefined
    c.branchError = ''
    fail('')
    setOpen(false)
    redraw()
    focus()
  }
  useLayoutEffect(() => {
    if (!ui.covered && ui.p?.content.active === id) focus()
  }, [ui.covered, ui.p?.content.active, id])
  useEffect(() => {
    const key = (e) => {
      if (
        ui.covered ||
        ui.p?.content.active !== id ||
        composing(e) ||
        !(e.metaKey || e.ctrlKey) ||
        e.shiftKey
      )
        return
      if (e.key.toLowerCase() === 'f') {
        e.preventDefault()
        // Asking again keeps the words and selects them.
        setFind(find ?? '')
        findField.current?.select()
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
    if (busy || forking || c.loading || c.pasting || c.editing) return
    try {
      await startOver(id, c)
      setOpen(false)
      fail('')
      setFind(null)
      focus()
    } catch (e) {
      fail(e.message)
    }
  }
  function beginEdit(entry) {
    if (c.pasting) return
    if (c.nextSteer === entry) c.nextSteer = null
    c.editing = { entry, draft: c.draft, folds: c.folds, files: c.files, recall: c.recall }
    c.files = entry.files.slice()
    c.recall = null
    draft(entry.preview ?? entry.prompt, entry.folds)
    setOpen(false)
    focus()
  }
  function finishEdit(save) {
    if (c.pasting) return
    const edit = c.editing
    if (save) {
      if (!edit.entry.uncertain) edit.entry.warning = ''
      Object.assign(edit.entry, {
        prompt: composer.expand(c),
        preview: c.draft,
        folds: c.folds,
        files: c.files,
      })
    }
    c.files = edit.files
    c.recall = edit.recall
    c.editing = null
    draft(edit.draft, edit.folds)
    setOpen(false)
    focus()
    sendNext(id, c)
  }
  function move(entry, index) {
    c.queue.splice(c.queue.indexOf(entry), 1)
    c.queue.splice(index, 0, entry)
    redraw()
  }
  function sendNow(entry, confirmed = false) {
    if (
      chats.get(id) !== c ||
      c.branching ||
      c.editing ||
      !c.queue.includes(entry) ||
      c.steering === entry
    )
      return
    if (canSteer(c, entry)) return steer(id, c, entry)
    if (c.status === 'working') {
      if (c.steering && !crossAgent(c, entry) && compatible(c.activeSettings, entry)) c.nextSteer = entry
      c.paused = false
      return move(entry, 0)
    }
    if (c.steering) return
    if (reviewSwitch(c, entry)) {
      if (!empty || c.pasting) return fail('Save or clear your draft to review this switch.')
      c.queue.splice(c.queue.indexOf(entry), 1)
      c.files = entry.files
      c.target = entry.agent
      c.shared = entry.shared
      draft(entry.prompt)
      return focus()
    }
    if (!confirmed && needsConfirmation(c, entry))
      return ui.confirm(
        'Allow full access?',
        'This queued message was saved with broader permissions. Allow them for this message only?',
        () => sendNow(entry, true),
        'Allow once',
      )
    c.queue.splice(c.queue.indexOf(entry), 1)
    c.paused = false
    c.branchError = ''
    sendTurn(id, c, entry)
  }
  const empty = !c.draft.trim() && !c.files.length
  const latestSubmit = useRef()
  latestSubmit.current = submit
  const connecting = c.connection === 'connecting'
  function connect() {
    if (c.connection === 'connecting' || c.status === 'working' || c.branching || c.loading) return
    if (needsConfirmation(c, preferences())) return authorize(connect)
    fail('')
    connectChat(id, c)
  }
  async function submit(confirmed = false) {
    if (connecting) return
    if (c.assigning || c.pasting || c.continuing || empty || c.loading || (!busy && c.steering))
      return
    if (forking) return
    c.branchError = ''
    fail('')
    const prompt = composer.expand(c)
    if (prompt.length > maxPromptLength)
      return fail('Message exceeds ' + maxPromptLength + ' characters.')
    if (c.editing) {
      if (c.editing.entry.switch && /^\/[\w.:-]+(?:\s|$)/.test(prompt))
        return fail('Send commands separately from an agent switch.')
      return finishEdit(true)
    }
    if (switching) {
      if (!busy && !c.sessionId) return fail('Complete a turn before switching agents.')
      if (tasks?.size || addressError || /^\/[\w.:-]+(?:\s|$)/.test(prompt))
        return fail('Send a regular message to switch agents. Use commands and assignments separately.')
      if (shared.text.length > budget(prompt)) return fail('Shorten the shared context or message.')
    }
    const question = sideQuestion(prompt, kind.agent)
    if (question === '')
      return fail('Add a question after the command to open a side conversation.')
    if (question && !busy && !c.sessionId && kind.agent === 'claude')
      return fail('Send a message in this Claude chat before asking a side question.')
    if (!busy && isClear({ prompt, files: c.files })) {
      draft('')
      return fresh()
    }
    try {
      if (addressError) throw Error(addressError)
      if (tasks?.size) {
        if (c.files.length) throw Error('Remove attachments before assigning tasks.')
        // Validate the entire batch before mutating the first recipient.
        const deliveries = Array.from(tasks, ([peer, body]) => {
          if (peer.terminal) return { peer, body }
          const dest = conversation(peer.id)
          dest.agent ??= peer.agent
          if (
            dest.agent !== peer.agent ||
            dest.loading ||
            dest.branching ||
            dest.editing ||
            dest.steering ||
            dest.queue.length >= 32 ||
            dest.approval ||
            dest.status === 'blocked'
          )
            throw Error('@' + peer.name + ' is unavailable. No tasks sent.')
          const turn = { prompt: body, files: [], agent: peer.agent, ...settingsOf(dest) }
          if (needsConfirmation(dest, turn))
            throw Error('@' + peer.name + ' is unavailable. No tasks sent.')
          return { peer, dest, turn }
        })
        const terminal = deliveries.filter((d) => d.peer.terminal)
        if (terminal.length) {
          // No transaction spans the terminal host and the local chat queue.
          if (terminal.length !== deliveries.length)
            throw Error('Send terminal and chat assignments separately.')
          c.assigning = true
          redraw()
          try {
            await service({
              op: 'assignTeam',
              id,
              tasks: terminal.map(({ peer, body }) => ({
                id: peer.id,
                epoch: peer.terminal.epoch,
                prompt: body,
              })),
            })
          } finally {
            c.assigning = false
            redraw()
          }
          if (chats.get(id) !== c || composer.expand(c) !== prompt) return
        }
        for (const { peer, dest, turn } of deliveries) {
          if (peer.terminal) continue
          if (dest.status === 'working' || dest.queue.length) {
            dest.queue.push(turn)
            viewEvent({ chat: peer.id })
          } else startTurn(peer.id, dest, turn)
        }
        c.recall = null
        draft('')
        setOpen(false)
        ui.toast('Assigned to ' + deliveries.map(({ peer }) => '@' + peer.name).join(', '))
        return focus()
      }
    } catch (e) {
      return fail(e.message)
    }
    if (busy && c.queue.length >= 32) return fail('The message queue is full.')
    // Access is confirmed only for a message this chat's agent receives, after mentions.
    // The confirmation can outlast this render; its busy state may be stale by then.
    const turn = { prompt, preview: c.draft, folds: c.folds, files: c.files, agent: target,
      ...(switching ? { ...mapped, switch: true, shared: c.shared } : preferences()) }
    if (needsConfirmation(c, turn)) {
      if (!switching) return authorize(() => latestSubmit.current())
      if (!busy && confirmed !== target) return ui.confirm(
        'Allow full access for ' + chatAgents[target] + '?',
        'This starts a new session with broader permissions. Allow them for this message only?',
        () => {
          if (chats.get(id) === c && c.target === target && composer.expand(c) === prompt)
            latestSubmit.current(target)
        },
        'Allow once',
      )
    }
    c.target = c.shared = undefined
    c.files = []
    c.recall = null
    draft('')
    setOpen(false)
    fail('')
    navigation.current?.toLatest()
    if (busy) {
      c.queue.push(turn)
      redraw()
    } else sendTurn(id, c, turn)
    focus()
  }
  const limit = limitNotice(c.limit)
  useEffect(() => {
    if (!limit || !c.limit?.reset) return
    // A quiet chat has no further events to expire its live notice.
    return afterReset(c.limit.reset, () => {
      if (chats.get(id) === c) redraw()
    })
  }, [id, c, c.limit, limit])
  // Claude copies its saved session at any time. Codex forks between turns.
  const canFork = c.sessionId && !c.switching && !forking && !c.loading && (!busy || kind.agent === 'claude')
  function recoveryActions(m, index) {
    const retry = composer.retryMessage(c.messages, index)
    const disabled =
      busy || forking || c.loading || c.steering || c.editing || c.assigning
    const resume = (entry) => {
      if (disabled || chats.get(id) !== c || c.status === 'working' || c.messages[index] !== m)
        return
      if (entry.prompt.length > maxPromptLength)
        return fail('Message exceeds ' + maxPromptLength + ' characters.')
      if (entry.files.length > 4) return fail('This turn has more than four images.')
      fail('')
      if (needsConfirmation(c, preferences())) return authorize(() => resume(entry))
      navigation.current?.toLatest()
      startTurn(id, c, { ...entry, ...preferences() })
      focus()
    }
    const reset = c.limit?.reached && c.limit.reset
    const last = index === c.messages.length - 1
    const schedule = () => {
      if (c.cancelContinue) {
        c.cancelContinue()
        c.cancelContinue = null
      } else if (reset > Date.now()) {
        const session = c.sessionId
        const settings = preferences()
        c.cancelContinue = afterReset(reset, () => {
          c.cancelContinue = null
          if (chats.get(id) !== c || c.sessionId !== session || c.messages.at(-1) !== m) return
          c.limit = null
          if (
            c.status !== 'blocked' ||
            c.queue.length ||
            c.editing ||
            c.loading ||
            c.branching ||
            c.pasting ||
            c.continuing ||
            c.steering ||
            c.assigning ||
            c.approval ||
            needsConfirmation(c, settings) ||
            Object.keys(settings).some((k) => c[k] !== settings[k])
          ) {
            viewEvent({ chat: id })
            return
          }
          startTurn(id, c, { prompt: 'Continue from where you stopped.', files: [], ...settings })
        })
      }
      redraw()
    }
    return (
      <div className="chat-recovery">
        {retry && m.outcome !== 'Stopped' && (
          <button
            disabled={!!disabled}
            title="Send this message again"
            onClick={() => resume(retry)}
          >
            Retry
          </button>
        )}
        {retry && (
          <button
            disabled={!!disabled}
            title="Ask the agent to go on from where it stopped"
            onClick={() => resume({ prompt: 'Continue from where you stopped.', files: [] })}
          >
            Continue
          </button>
        )}
        {last &&
          retry &&
          m.outcome === 'Failed' &&
          c.sessionId &&
          (c.cancelContinue || reset > Date.now()) && (
            <button
              disabled={!c.cancelContinue && (disabled || needsConfirmation(c, preferences()))}
              title={
                needsConfirmation(c, preferences())
                  ? 'Confirm access with a manual continuation first.'
                  : undefined
              }
              onClick={schedule}
            >
              {c.cancelContinue
                ? 'Cancel scheduled continuation'
                : 'Continue at ' +
                  new Date(reset).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}
            </button>
          )}
        <small className="chat-interrupted">
          {m.outcome}
          {m.outcomeSeconds != null && ' · ' + durationLabel(m.outcomeSeconds)}
        </small>
      </div>
    )
  }
  function quote(text) {
    const field = input.current
    if (!field || !text) return
    const at = field.selectionDirection === 'backward' ? field.selectionStart : field.selectionEnd
    editText(composer.quote(c, at, text))
  }
  function transcriptKey(e) {
    const primary =
      window.flowmux.platform === 'darwin' ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey
    if (!primary || !e.shiftKey || e.altKey || composing(e) || e.key.toLowerCase() !== 'q') return
    const text = transcriptSelection(e.currentTarget)
    if (!text) return
    e.preventDefault()
    if (!e.repeat) quote(text)
  }
  function transcriptMenu(e) {
    // Opening a modal moves focus and can collapse the selection.
    const text = transcriptSelection(e.currentTarget)
    const turn = turns[e.target.closest('.chat-message.reply')?.closest('[data-turn]')?.dataset.turn]
    ui.paneMenu(e, pane, [
      ['Copy', text && (() => window.flowmux.copy(text))],
      ['Quote in Reply', text && (() => quote(text))],
      ...(turn?.status === 'Completed'
        ? [['Run check or compare PNGs…', () => setVerifyQuestion(turn.question)]]
        : []),
      [
        'Paste',
        () =>
          requestAnimationFrame(() => {
            const field = input.current
            if (!field?.isConnected || field.ownerDocument.querySelector('dialog[open]')) return
            field.focus()
            if (field.ownerDocument.activeElement === field) window.flowmux.paste()
          }),
        'separator',
      ],
      // GTK offers a fork only for providers that can fork (chat_pane.rs).
      ...(['claude', 'codex'].includes(kind.agent)
        ? [
            [
              'Fork conversation',
              () =>
                canFork
                  ? forkConversation()
                  : ui.toast(c.sessionId && busy
                      ? 'Codex can fork once this turn ends.'
                      : 'This chat can fork once it has a conversation.'),
            ],
          ]
        : []),
    ])
  }
  function rewind(message) {
    if (c.draft || c.files.length || c.pasting || c.recovered?.length)
      return ui.toast('Save or clear your draft and recovered messages before rewinding.')
    const withFiles = kind.agent === 'claude' && c.sessionId && message.fileSession === c.sessionId
    const restore = async (rewindFiles) => {
      if (
        chats.get(id) !== c ||
        !c.messages.includes(message) ||
        c.status === 'working' ||
        c.branching ||
        c.queue.length ||
        c.draft ||
        c.files.length ||
        c.pasting ||
        c.continuing ||
        c.recovered?.length
      )
        return
      c.rewinding = c.branching = true
      redraw()
      try {
        const copy = await service({
          op: 'forkChat',
          id,
          sessionId: c.sessionId,
          checkpoint: message.checkpoint,
          rewind: true,
          rewindFiles,
        })
        if (copy.cancelled || chats.get(id) !== c) return
        c.cancelContinue?.()
        chats.delete(id)
        const next = conversation(id)
        Object.assign(next, settingsOf(c), {
          files: copy.files,
          catalog: c.catalog || undefined,
          caret: copy.draft.length,
          restoreCaret: true,
        })
        ui.freshChat(id)
        viewEvent({ chat: id, branch: copy, draft: copy.draft })
        setFind(null)
        fail('')
      } catch (e) {
        fail(e.message)
      } finally {
        c.rewinding = c.branching = false
        if (chats.has(id)) redraw()
      }
    }
    ui.confirm(
      'Rewind to this message?',
      'This message returns to the composer. Later messages leave this chat. The original conversation stays in Agent sessions. ' +
        (withFiles
          ? 'You can also undo Claude’s file edits since this message.'
          : 'Files are unchanged.'),
      () => restore(false),
      withFiles ? 'Rewind Messages' : 'Rewind',
      withFiles ? { label: 'Rewind Messages and Files', run: () => restore(true) } : undefined,
    )
  }
  async function forkConversation(checkpoint) {
    if (!canFork || c.branching) return
    c.branching = true
    c.branchError = ''
    fail('')
    redraw()
    try {
      await service({
        op: 'forkChat',
        id,
        sessionId: c.sessionId,
        checkpoint,
        preferences: preferences(),
      })
    } catch (e) {
      c.branchError = e.message
    } finally {
      c.branching = false
      if (chats.get(id) === c) {
        redraw()
        sendNext(id, c)
      }
    }
  }
  const handoff = (agent) => {
    const history = c.messages
      .filter((m) => !m.error)
      .map((m) => (m.own ? '**You:** ' : '**' + (chatAgents[m.agent] || provider) + ':** ') + m.body)
      .join('\n\n')
      .slice(-49152)
    ui.resume({
      provider: agent,
      draft:
        'Continue this conversation, which I had with ' +
        provider +
        '. Here is what was said:\n\n' +
        history +
        '\n\nContinue from where it stopped.',
    })
  }
  // The chat's catalog: Add Chat's, else read once for this tab.
  const loadCatalog = () => {
    if (c.catalog !== undefined) return
    c.catalog = null
    const request = { op: 'chatCatalog', provider: c.agent, cwd: kind.cwd }
    c.catalogRequest = service({ ...request, cached: true })
      .then((cached) => cached || service(request))
      .then((catalog) => {
        if (request.provider !== c.agent) return
        c.catalog = catalog
        if (chats.get(id) === c) redraw()
      })
      .catch(() => {
        // Without settings the menu offers the rest; opening it again retries.
        if (request.provider === c.agent) c.catalog = undefined
      })
  }
  const options = chatOptions(c)
  const pick = (change) => () => {
    Object.assign(c, change)
    redraw()
    focus()
  }
  const list = (group, choices, current, choose) =>
    choices.map((x) => [x.label, pick(choose(x)), '', x.description, group, x.id === current])
  const continueInTerminal = async () => {
    if (!c.sessionId) return fail('This chat has no agent session yet.')
    if (busy) return fail('Wait for the turn to end before continuing in a terminal.')
    if (c.continuing) return
    // Like GTK's paused queue: a message sent while the session ends would resume
    // it here as well as in the terminal.
    c.continuing = true
    try {
      await service({ op: 'continueInTerminal', id, sessionId: c.sessionId, pane: ui.p.id })
      c.allowedAccess = undefined
      c.ready = false
    } catch (e) {
      fail(e.message)
    } finally {
      c.continuing = false
    }
  }
  // GTK's chat settings popover: the agent's own choices, Plan, then actions.
  const settings = (e) => {
    loadCatalog()
    const update = ui.menu(e, settingsItems())
    if (c.catalog === null) c.catalogRequest.then(() => update(settingsItems()))
  }
  function settingsItems() {
    const { models, model, efforts, effort, speeds, speed, accesses, access } = chatOptions(c)
    const roles = roleSettings(c.catalog, model?.id, c.orchestrator)
    return [
      ...(c.catalog === null ? [['Loading agent settings…', null]] : []),
      ...list('Model', models, model?.id, (m) => {
        const next = chatOptions({ ...c, model: m.id })
        return {
          // A session keeps the previous model if the next turn omits its ID.
          model: m.id,
          orchestrator: roleSettings(c.catalog, m.id, c.orchestrator),
          effort: next.efforts.some((x) => x.id === c.effort) ? c.effort : '',
          speed: next.speeds.some((x) => x.id === c.speed) ? c.speed : '',
        }
      }),
      ...(roles
        ? ['planner', 'executor'].flatMap((role) =>
            c.catalog.orchestrator[role].flatMap((m) =>
              list(
                role === 'planner' ? 'Planner' : 'Executor',
                m.levels.map((v) => ({ id: v.id, label: v.id })),
                roles[role],
                (v) => ({
                  model: role === 'planner' ? m.id : model.id,
                  orchestrator: { ...roles, [role]: v.id },
                }),
              ),
            ),
          )
        : []),
      ...list('Reasoning intensity', efforts, effort, (x) => ({ effort: x.id })),
      ...list('Speed', speeds, speed, (x) => ({ speed: x.id })),
      ...list('Access', accesses, access, (x) => ({
        access: x.id,
        allowedAccess: x.id === c.allowedAccess ? c.allowedAccess : undefined,
      })),
      ...(!supportsPlan(kind.agent) && !c.plan
        ? []
        : [
            [
              c.plan ? '✓ Plan' : 'Plan',
              pick({ plan: !c.plan }),
              '',
              'Prepare plans with read-only access until turned off',
            ],
          ]),
      [
        'New conversation',
        !busy &&
          !forking &&
          !c.loading &&
          !c.editing &&
          (() =>
            ui.confirm(
              'Start a new conversation?',
              'This ends the current conversation and clears this chat. It stays in Agent sessions. Your draft and queued messages stay here.',
              fresh,
              'Clear',
            )),
        '',
        'Start over in this pane with the same agent and settings',
      ],
      ...(kind.agent === 'cline'
        ? []
        : [
            [
              'Fork conversation',
              canFork && (() => forkConversation()),
              '',
              'Continue this conversation in a new tab; this one stays as it is',
            ],
          ]),
      [
        'Hand off to another agent',
        // GTK asks which agent; every other chat agent is offered.
        !!c.messages.length &&
          !busy &&
          Object.entries(chatAgents)
            .filter(([agent]) => agent !== kind.agent)
            .map(([agent, name]) => [name, () => handoff(agent)]),
        '',
        "Open another agent's chat with this conversation in its message",
      ],
      [
        'Copy session ID',
        c.sessionId && (() => window.flowmux.copy(c.sessionId)),
        '',
        "Copy the agent's ID for this conversation",
      ],
      ...(kind.agent === 'cline'
        ? []
        : [
            [
              'Continue in a terminal',
              c.sessionId && !busy && continueInTerminal,
              '',
              "End this chat's connection and resume the conversation in a terminal tab",
            ],
          ]),
      ['End session', busy ? stop : () => ui.closeTab(ui.p, tab)],
    ]
  }
  useEffect(() => {
    if (kind.agent === 'cline') loadCatalog()
  }, [id, kind.agent])
  const canAttach = kind.agent !== 'cline' || c.catalog?.clineAcp
  const picker = useRef()
  async function attach(files, clipboard = false) {
    if (c.rewinding || c.pasting || !files.length) return
    const images = files.filter(isImage)
    if (!canAttach && images.length) return fail('Image attachments require Cline with ACP.')
    if (!clipboard || !images.length) {
      const paths = files
        .filter((f) => !isImage(f))
        .map((f) => window.flowmux.pathForFile(f))
        .filter(Boolean)
      if (paths.length) {
        const text = input.current,
          offset = text.selectionStart
        const root =
          kind.cwd?.replace(/[\\/]+$/, '') + (window.flowmux.platform === 'win32' ? '\\' : '/')
        const mentions = paths
          .map((p) => '@' + (p.startsWith(root) ? p.slice(root.length) : p) + ' ')
          .join('')
        const prefix = c.draft.slice(0, offset)
        const result = prefix + (prefix && !/\s$/.test(prefix) ? ' ' : '') + mentions
        c.recall = null
        editText(composer.replace(c, offset, text.selectionEnd, result.slice(offset)))
        focus()
      } else if (!images.length) return fail('Only local files can be attached.')
    }
    if (!images.length) return
    if (c.files.length + images.length > 4) return fail('Attach at most four images.')
    const list = c.files
    c.pasting = true
    c.recall = null
    setOpen(false)
    fail('')
    redraw()
    const errors = new Set()
    const active = () => chats.get(id) === c && list === c.files
    try {
      const budget = await service({ op: 'imageBudget', id, files: list, count: images.length })
      for (const file of images) {
        try {
          const data = await encode(file, budget)
          if (!active()) return
          const image = await service({ op: 'pasteImage', id, files: list, ...data })
          if (!active()) return
          list.push(image)
        } catch (e) {
          errors.add(e.message)
        }
      }
    } catch (e) {
      errors.add(e.message)
    } finally {
      c.pasting = false
      if (chats.get(id) === c) {
        if (errors.size) fail([...errors].join(' '))
        redraw()
        focus()
      }
    }
  }
  const background =
    ui.options.theme_overrides?.chat_background ||
    (!ui.options.theme && ui.options.user_theme?.chat_background)
  function describeLink(e) {
    const link = e.target.closest('.chat-link')
    if (!link || link.dataset.loading || !reference(link.dataset.url)) return
    link.dataset.loading = 'true'
    service({ op: 'describeGitHub', id, url: link.dataset.url })
      .then((text) => {
        if (text && link.isConnected) link.title = text
      })
      .catch(() => {})
      .finally(() => {
        delete link.dataset.loading
      })
  }
  async function openProjectFile(path) {
    const request = (op, args) => service({ op, id, ...args })
    try {
      const { file, line, heading } = await request('chatFile', { path })
      return openLocalFile(file, request, ui, () => {
        if (line) revealLines.set(file, line - 1)
        else if (markdownFile.test(file)) readerFiles.set(file, heading)
        send({ op: 'surface', pane: pane.id, kind: 'editor', value: file })
      })
    } catch (e) { ui.toast(e.message) }
  }
  function openLink(e) {
    if (e.type === 'keydown' && (e.key !== 'Enter' || e.repeat)) return
    const link = e.target.closest('.chat-link, .chat-pr')
    if (link?.dataset.file) {
      e.preventDefault()
      return openProjectFile(link.dataset.file)
    }
    const url = webUrl(link?.dataset.url)
    if (!url) return
    e.preventDefault()
    const pane = e.currentTarget.closest('[data-pane]').dataset.pane
    if (e.ctrlKey || e.metaKey)
      service({ op: 'openWebLink', id, url }).catch((err) => fail(err.message))
    else send({ op: 'surface', pane, kind: 'browser', value: url })
  }
  return (
    <div
      className="conversation"
      onPointerOver={describeLink}
      onFocus={describeLink}
      onClick={openLink}
      onKeyDown={openLink}
      style={{
        fontSize: (16 * (ui.options.chat_text_percent || 100) * size) / 10000 + 'px',
        lineHeight: (ui.options.chat_line_height_percent || 150) / 100,
        background: validColor(background) ? background : undefined,
      }}
    >
      <div className="location row">
        <span title={kind.cwd} className="grow">
          {kind.cwd}
        </span>
        {/* Claude has no process between turns, yet stays ready for the next one. */}
        {!busy && !forking && !c.loading && !switching &&
          (connecting || !(ui.liveAgents.has(id) || (kind.agent === 'claude' && c.ready))) &&
          <button aria-label="Connect" disabled={connecting} onClick={connect}>{connecting ? 'Connecting…' : 'Connect'}</button>}
        <small role="status">
          {c.connectionError || (c.connection === 'connected' ? 'Connected' :
            c.connection === 'checked' ? 'Connection checked' : connecting ? 'Connecting…' : forking
            ? 'Forking…'
            : c.loading
              ? 'Loading history…'
              : busy
                ? c.approval
                  ? c.approval.questions
                    ? 'Waiting for answer'
                    : 'Waiting for approval'
                  : retries[c.retry]?.label || 'Working…'
                : c.status === 'blocked'
                  ? 'Error'
                  : c.messages.some((m) => m.work?.some(ongoing))
                    ? 'Background work'
                  : c.sessionId
                    ? 'Ready'
                    : 'Ready to connect')}
        </small>
        {turns.length > 0 && (
          <Outline turns={turns} messages={c.messages} navigation={navigation} />
        )}
      </div>
      {limit && (
        <div className="chat-limit" role="status">
          {limit}
        </div>
      )}
      <Transcript
        navigation={navigation}
        turns={turns}
        messages={c.messages}
        partial={partial}
        match={hit?.i}
        query={query}
        occurrence={hit ? position - hit.start : 0}
        onContextMenu={transcriptMenu}
        onKeyDown={transcriptKey}
        renderTime={(turn, latest) => {
          const work = c.messages.slice(turn.start, turn.end).flatMap(m => m.work || [])
          const usage = c.messages[turn.end - 1]?.stats?.usage
          const running = latest && busy
          const complete = !running && turn.status === 'Completed'
          if (!running && !complete && !work.length) return null
          return <>
            {complete && <>
              <ChangedFiles latest={latest} open={openProjectFile} insert={text => insertSnippet(id, text)}
                review={() => ui.toggleReview(pane)} tab={id} rows={work} toast={ui.toast} />
              <Verify id={id} sessionId={turn.start < segmentStart ? undefined : c.sessionId}
                turn={turn.question} index={turn.start - segmentStart} toast={ui.toast}
                open={verifyQuestion === turn.question} setVerifyQuestion={setVerifyQuestion} />
            </>}
            <TurnTime work={work} started={running ? c.started : null} elapsed={turn.elapsed}
              caption={running ? retries[c.retry]?.label || (turn.pending ? turn.status : 'Working…') : turn.status} />
            {complete && usage && <small className="turn-usage">
              {[
                turnTokens(usage.input_tokens, 'input'),
                turnTokens(usage.output_tokens, 'output'),
                Number.isFinite(usage.cost) && '$' + usage.cost.toFixed(usage.cost < 0.01 ? 4 : 2),
              ].filter(Boolean).join(' · ')}
            </small>}
          </>
        }}
        renderRow={(m, i) => (
          <div key={i} data-row={i} className={find && hit?.i === i ? 'match' : ''}>
            {m.switched && <details className="switch-marker">
              <summary>{chatAgents[m.switched.from]} → {chatAgents[m.agent || c.agent]}</summary>
              {m.switched.edited ? m.switched.shared ? 'Custom context' : 'No history shared'
                : m.switched.included + ' turns shared · ' + m.switched.omitted + ' omitted'}
              {' · Earlier attachments and tool logs excluded'}
            </details>}
            {!m.own && !m.error && (segmentStart > 0 || c.switching) &&
              <small className="reply-agent">{chatAgents[m.agent || c.agent]}</small>}
            <Message
              message={m}
              searching={hit?.i === i}
              final={
                !m.own &&
                !m.error &&
                (i === c.messages.length - 1
                  ? !busy
                  : c.messages[i + 1].own && !c.messages[i + 1].steered)
              }
              tab={id}
              rewind={
                m.own &&
                !m.steered &&
                m.checkpoint &&
                !m.switched &&
                canFork &&
                !busy &&
                !c.queue.length &&
                ['codex', 'claude'].includes(kind.agent)
                  ? () => rewind(m)
                  : null
              }
              fork={m.own && m.checkpoint && canFork ? forkConversation : null}
            />
            {m.receipts?.map((entry, j) => (
              <Receipt key={j} entry={entry} />
            ))}
            {!!m.work?.length && (
              <ChatWork tab={id} toast={ui.toast}
                rows={m.work}
                live={busy && m.workTurn === c.workTurn}
                query={find && hit?.i === i ? find.toLowerCase() : ''}
              />
            )}
            {m.receiptOnly ? <small>{m.outcome} · {durationLabel(m.outcomeSeconds)}</small>
              : m.outcome && !m.archived && recoveryActions(m, i)}
          </div>
        )}
      >
        {find !== null && (
          <div className="row chat-find">
            <input
              autoFocus
              ref={findField}
              placeholder="Find in conversation"
              aria-label="Find in conversation"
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
                if (e.key === 'Enter' && !composing(e)) selectMatch(match + (e.shiftKey ? -1 : 1))
              }}
            />
            <small>
              {totalMatches ? position + 1 : 0} / {totalMatches}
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
      </Transcript>
      {c.approval && <Approval key={c.approval.key} id={id} request={c.approval} />}
      {c.retry && (
        <div className="chat-limit" role="status">
          {retries[c.retry].notice}
        </div>
      )}
      {!c.retry && !c.approval && c.activity && c.status !== 'idle' && (
        <div className="chat-activity" title={c.activity}>
          {c.activity}
        </div>
      )}
      {(error || c.branchError) && (
        <div className="warning" role="alert">
          {error || c.branchError}
        </div>
      )}
      {!!tasks?.size && (
        <div className="chat-activity" role="status">
          Assign to{' '}
          {Array.from(tasks.keys(), (a) => '@' + a.name + ' (' + a.label + ')').join(', ')}
        </div>
      )}
      {warning && (
        <div className="warning" role="alert">
          {warning}
        </div>
      )}
      {jobs.length > 0 && (
        <details className="chat-queue team-jobs" open>
          <summary>
            Terminal tasks ·{' '}
            {
              jobs.filter((j) =>
                ['queued', 'pasting', 'sent', 'running', 'waiting'].includes(j.state),
              ).length
            }{' '}
            active
          </summary>
          {jobs.map((job) => (
            <div className="row queued" key={job.id} data-task={job.state}>
              <button
                disabled={!ui.teamTasks.agents[job.target]}
                onClick={() => ui.focusAgent(job.target)}
              >
                {job.agent}-{job.target.slice(0, 8)}
              </button>
              <span className="grow" title={job.prompt}>
                {job.prompt}
              </span>
              <strong>
                {job.state === 'queued' && ui.teamTasks.agents[job.target]?.status === 'input'
                  ? 'pending input'
                  : job.state}
              </strong>
              {['recovered', 'unconfirmed'].includes(job.state) && (
                <>
                  <button
                    disabled={!empty || !!c.editing || c.assigning}
                    title="Check the previous delivery and recipient before sending again"
                    onClick={() => replaceDraft(job.prompt, job.prompt.length, false)}
                  >
                    Review
                  </button>
                  <Tool
                    name="x"
                    label="Dismiss task"
                    run={() => send({ op: 'cancelTask', task: job.id })}
                  />
                </>
              )}
              {job.state === 'queued' && (
                <Tool
                  name="x"
                  label="Cancel queued task"
                  run={() => send({ op: 'cancelTask', task: job.id })}
                />
              )}
            </div>
          ))}
        </details>
      )}
      {!!c.recovered?.length && (
        <div className="chat-queue">
          <small>Recovered messages · Check delivery and attachments before sending.</small>
          {c.recovered.map(({ prompt, files, agent, shared }, i) => (
            <div className="queued" key={i}>
              <button
                title={prompt || (files.length === 1 ? '1 image' : files.length + ' images')}
                disabled={!!c.editing || c.pasting || (!!agent && agent !== target && !empty)}
                onClick={() => {
                  if (c.files.length + files.length > 4) return fail('Attach at most four images.')
                  c.recall = null
                  if (agent) c.target = agent
                  c.shared = shared
                  c.files = c.files.concat(files)
                  c.recovered.splice(i, 1)
                  prepareReview(id, prompt)
                  focus()
                }}
              >
                Add to draft · {agent && chatAgents[agent] + ' · '}{prompt.slice(0, 48)}
                {files.length > 0 &&
                  (prompt ? ' · ' : '') + files.length + (files.length === 1 ? ' image' : ' images')}
              </button>
              <Tool
                name="x"
                label="Dismiss recovered message"
                run={() => {
                  c.recovered.splice(i, 1)
                  redraw()
                }}
              />
            </div>
          ))}
        </div>
      )}
      {c.queue.length > 0 && (
        <div className="chat-queue">
          <small>{c.queue.length} queued{!busy && queuePaused(c) || c.paused ? ' · Paused' : ''}</small>
          {c.queue.map((t, i) => {
            const editing = c.editing?.entry === t
            const pending = c.steering === t,
              ready = canSteer(c, t)
            const action = pending ? 'Steering' : ready ? 'Steer' : busy ? 'Send next'
              : reviewSwitch(c, t) ? 'Review switch' : 'Send now'
            return (
              <div className={'row queued' + (editing ? ' editing' : '')} key={i}>
                {t.agent && <strong>{crossAgent(c, t) ? '→ ' : ''}{chatAgents[t.agent]}</strong>}
                <span className="grow" title={t.prompt}>
                  {t.prompt || 'Pasted image · ' + t.files.length}
                </span>
                <Tool
                  name={pending ? 'pending' : ready || !busy ? 'send' : 'next'}
                  label={action}
                  title={
                    ready
                      ? 'Steer · Add this message to the running turn'
                      : busy && !pending
                        ? 'Send next · Goes first when the running turn ends'
                        : action
                  }
                  run={c.editing || pending || (!busy && c.steering) ? null : () => sendNow(t)}
                />
                <Tool
                  name={editing ? 'x' : 'edit'}
                  label={editing ? 'Cancel queued edit' : 'Edit queued message'}
                  run={
                    editing
                      ? () => finishEdit(false)
                      : c.editing || pending
                        ? null
                        : () => beginEdit(t)
                  }
                />
                <Tool
                  name="up"
                  label="Move queued message up"
                  run={!c.editing && !pending && i > 0 ? () => move(t, i - 1) : null}
                />
                <Tool
                  name="lower"
                  label="Move queued message down"
                  run={
                    !c.editing && !pending && i + 1 < c.queue.length ? () => move(t, i + 1) : null
                  }
                />
                <Tool
                  name="trash"
                  label="Remove queued message"
                  run={
                    editing || pending
                      ? null
                      : () => {
                          if (c.nextSteer === t) c.nextSteer = null
                          c.queue.splice(i, 1)
                          if (!c.queue.length) c.paused = false
                          redraw()
                        }
                  }
                />
              </div>
            )
          })}
        </div>
      )}
      {switching && <div className="switch-preview">
        <div className="row">
          <strong className="grow">{busy ? 'After this turn → ' : 'Switch to '}{chatAgents[target]}</strong>
          <button onClick={() => selectAgent(c.agent)}>Cancel switch</button>
        </div>
        <small>New session · Default model, effort and speed · {mapped.plan ? 'Plan' :
          mapped.access === 'workspace' ? 'Workspace writes' : mapped.access === 'default' ? 'Ask' : 'Full Access (confirm again)'}</small>
        <details>
          <summary>{shared.edited ? shared.text ? 'Custom context' : 'No history shared'
            : shared.included + ' turns shared · ' + shared.omitted + ' omitted' +
              (busy ? ' · Updates after this reply' : '')} · Review</summary>
          <small>Review messages for sensitive text. Earlier images, tool logs and approvals stay here.
            Editing freezes this text and excludes pending replies.</small>
          <textarea aria-label="Shared context" value={shared.text}
            onChange={e => { c.shared = e.target.value; redraw() }} />
          <button onClick={() => { c.shared = ''; redraw() }}>Share no history</button>
          <button onClick={() => { c.shared = undefined; redraw() }}>Use recent turns</button>
        </details>
      </div>}
      <div
        className="compose"
        onDragOver={(e) => {
          if (e.dataTransfer.types.includes('Files')) {
            e.preventDefault()
            e.stopPropagation()
          }
        }}
        onDrop={(e) => {
          if (e.dataTransfer.files.length) {
            e.preventDefault()
            e.stopPropagation()
            attach([...e.dataTransfer.files])
          }
        }}
      >
        <input
          ref={picker}
          type="file"
          multiple
          hidden
          onChange={(e) => {
            const files = [...e.target.files]
            e.target.value = ''
            attach(files)
          }}
        />
        {(command || choices.length > 0) && (
          <div className="mention-menu">
            <div className="suggest-header">
              <strong>{command?.title || (agents.length ? 'Agents and files' : 'Files')}</strong>
              <span title="↑↓ select · Tab complete · Enter send or complete · Esc close">
                {choices.length ? '↑↓　Tab　Enter　Esc' : command?.keys}
              </span>
            </div>
            {!!choices.length && (
              <div role="listbox" aria-label={command?.title || 'Files'}>
                {choices.map((item, index) => {
                  const name = item.name || item
                  const n =
                    command && name.toLowerCase().startsWith(command.needle)
                      ? command.needle.length
                      : 0
                  return (
                    <button
                      key={item.id || name}
                      title={
                        command
                          ? ['/' + name, item.hint, item.description].filter(Boolean).join(' ')
                          : '@' + name
                      }
                      tabIndex={-1}
                      role="option"
                      aria-selected={index === selected}
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => chooseEntry(item, false)}
                    >
                      {command ? (
                        <>
                          <span className="suggest-name">
                            /<b>{name.slice(0, n)}</b>
                            {name.slice(n)}
                          </span>
                          {item.hint && <span className="suggest-hint">{item.hint}</span>}
                          <span className="suggest-description">{item.description}</span>
                        </>
                      ) : (
                        <span className="suggest-path">
                          <bdi>
                            @{name}
                            {item.label && ' · ' + item.label}
                          </bdi>
                        </span>
                      )}
                      <small>
                        {command
                          ? item.owner
                          : item.terminal
                            ? 'Terminal · ' + item.terminal.status
                            : item.id
                              ? 'Chat'
                              : name.endsWith('/')
                                ? 'Folder'
                                : 'File'}
                      </small>
                    </button>
                  )
                })}
              </div>
            )}
          </div>
        )}
        {c.files.length > 0 && (
          <div className="row files">
            {c.files.map((image, index) => (
              <div className="chip" key={image + index}>
                <Thumbnail tab={id} image={image} />
                Pasted image
                <button
                  title="Remove pasted image"
                  aria-label="Remove pasted image"
                  disabled={c.pasting}
                  onClick={() => {
                    fail('')
                    c.files = c.files.filter((_, i) => i !== index)
                    c.recall = null
                    redraw()
                    focus()
                  }}
                >
                  <Icon name="x" />
                </button>
              </div>
            ))}
          </div>
        )}
        {!!c.folds?.length && (
          <button
            className="chat-settings"
            onClick={() => {
              const text = composer.expand(c)
              editText({ draft: text, caret: text.length })
            }}
          >
            Expand pasted text ({c.folds.length})
          </button>
        )}
        <textarea
          ref={input}
          disabled={c.rewinding}
          aria-label="Chat message"
          onFocus={loadCatalog}
          placeholder={
            ui.w.team ? 'Assign tasks with @chat, one per line' : 'Message…   / for commands'
          }
          onCopy={clipboard}
          onCut={clipboard}
          onPaste={(e) => {
            if (e.clipboardData.files.length) {
              e.preventDefault()
              return attach([...e.clipboardData.files], true)
            }
            const text = e.clipboardData.getData('text/plain').replace(/\r\n?/g, '\n')
            // One line copied with its line break is still one line.
            if (!/\n[\s\S]/.test(text) || !text.trim()) return
            e.preventDefault()
            const { selectionStart, selectionEnd } = e.target
            editText(composer.replace(c, selectionStart, selectionEnd, text, true))
          }}
          value={c.draft}
          onSelect={(e) => {
            // A keydown can dispatch select before React commits the new text.
            if (c.restoreCaret || e.target.value !== c.draft) return
            c.caret = e.target.selectionStart
            setCaret(e.target.selectionEnd === c.caret ? c.caret : -1)
          }}
          onBlur={(e) => {
            c.caret = e.target.selectionStart
          }}
          onChange={(e) => {
            if (error) fail('')
            c.branchError = ''
            c.caret = e.target.selectionStart
            setCaret(c.caret)
            const edit = composer.change(c, e.target.value, c.caret)
            if (edit.draft !== e.target.value) return editText(edit)
            draft(edit.draft, edit.folds)
            setOpen(true)
            c.recall = null
          }}
          onKeyDown={(e) => {
            if (composing(e)) return
            if (c.editing && e.key === 'Escape' && !choices.length) {
              e.preventDefault()
              return finishEdit(false)
            }
            if (
              !e.shiftKey &&
              choices.length &&
              ['Enter', 'Tab', 'ArrowUp', 'ArrowDown', 'Escape'].includes(e.key)
            ) {
              e.preventDefault()
              if (e.key === 'Escape') setOpen(false)
              else if (e.key === 'Enter' || e.key === 'Tab')
                chooseEntry(choices[selected], e.key === 'Tab')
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
            if ((command || typeof mention === 'string') && e.key === 'Escape') {
              e.preventDefault()
              setOpen(false)
              return
            }
            // A held key that just closed a menu must not go on to stop the turn.
            if (
              e.key === 'Escape' &&
              busy &&
              !(e.repeat || e.shiftKey || e.ctrlKey || e.metaKey || e.altKey)
            ) {
              e.preventDefault()
              return stop()
            }
            if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault()
              submit()
            }
            if (e.shiftKey || e.ctrlKey || e.metaKey || e.altKey || c.editing || c.pasting) return
            if (e.key === 'Backspace' && !c.draft && c.files.length) {
              e.preventDefault()
              c.files = c.files.slice(0, -1)
              c.recall = null
              redraw()
              return
            }
            const older = e.key === 'ArrowUp'
            if (!older && !(e.key === 'ArrowDown' && c.recall)) return
            const { selectionStart: start, selectionEnd: end } = e.target
            if (start !== end) return
            if (
              older
                ? start !== 0 && (!c.recall || c.draft.slice(0, start).includes('\n'))
                : c.draft.slice(end).includes('\n')
            )
              return
            const prompts = c.messages.filter((m) => m.own && !m.automatic).reverse()
            const index = (c.recall?.index ?? -1) + (older ? 1 : -1)
            if (index >= prompts.length) return
            e.preventDefault()
            if (index < 0) {
              const previous = c.recall
              c.recall = null
              c.files = previous.files
              replaceDraft(previous.draft, previous.caret, previous.open, previous.folds)
            } else {
              c.recall ??= { draft: c.draft, folds: c.folds, files: c.files, caret: start, open }
              c.recall.index = index
              c.files = prompts[index].files?.slice() || []
              const body = prompts[index].body
              replaceDraft(body, older ? 0 : body.length, false)
            }
          }}
        />
        <div className="row chat-controls">
          {otherAgent(c.agent) && (busy || c.sessionId || switching) &&
            <button aria-label="Switch agent" title={'Switch agent · ' + chatAgents[otherAgent(c.agent)]}
              disabled={!!c.editing || connecting || forking || c.loading || c.continuing}
              onClick={() => selectAgent(switching ? c.agent : otherAgent(c.agent))}>
              ⇄ {switching || c.editing ? chatLabels[target] : 'Switch'}
            </button>}
          <button
            className="chat-settings"
            title="Chat settings"
            aria-label="Chat settings"
            disabled={!!c.editing || switching}
            onClick={settings}
          >
            {switching ? 'Default' : settingsSummary(provider, c, options)} ▾
          </button>
          {c.context && <ContextGauge chat={c} />}
          <div className="grow" />
          {canAttach && (
            <Tool
              name="paperclip"
              label="Attach files"
              run={() => {
                if (!c.pasting) picker.current?.click()
              }}
            />
          )}
          <TurnTime started={c.started} elapsed={c.elapsed} status={c.status} />
          {busy && !c.editing && empty ? (
            <button
              aria-label="Stop"
              title="Stop this turn (Esc) · Type to queue another message"
              onMouseDown={(e) => e.preventDefault()}
              onClick={stop}
            >
              <Icon name="stop" />
            </button>
          ) : (
            <button
              className="ok"
              title={
                c.editing
                  ? 'Enter to save changes · Esc to cancel · Shift+Enter for a new line'
                  : busy
                    ? 'Enter to queue · Esc to stop · Shift+Enter for a new line'
                    : 'Enter to send · Shift+Enter for a new line'
              }
              aria-label={c.editing ? 'Save queued message' : 'Send'}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => submit()}
              disabled={connecting || forking || c.loading || c.pasting || c.assigning || empty}
            >
              {c.editing ? <Icon name="check" /> : switching ? busy ? 'Queue' : 'Switch & send' : tasks?.size ? 'Assign' : 'Send'}
            </button>
          )}
        </div>
      </div>
    </div>
  )
}
export function browserUrl(tab) {
  return browserState.get(tab.id)?.url || tab.kind.initial_url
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
const taskPhases = {
  running: 'Running',
  user_needed: 'Your input needed',
  paused: 'You have control',
  stopped: 'Stopped',
  completed: 'Completed',
}
function BrowserTask({ task, run, downloads, children, expanded, setExpanded }) {
  const toggle = useRef()
  const open = !!task && expanded === task.task_id
  const { details, state, results, action_in_progress: busy } = task || {}
  const ended = state === 'completed' || state === 'stopped'
  const act = (command) => run('task', { command, task: task.task_id, revision: task.revision })
  const summary =
    task &&
    [taskPhases[state], details.name, details.waiting ?? details.step].filter(Boolean).join(' · ')
  const close = () => {
    setExpanded(null)
    toggle.current?.focus()
  }
  return (
    <>
      {task && (
        <div
          className={'browser-task-bar row ' + state}
          title="Stopping prevents new actions. Already dispatched site actions may still complete. The tab stays open."
        >
          <span className="grow" role="status" title={summary}>
            {summary}
          </span>
          {state === 'running' && (
            <button className="browser-primary" onClick={() => act('pause')}>
              Take control
            </button>
          )}
          {!ended && state !== 'running' && (
            <button className="browser-primary" disabled={busy} onClick={() => act('resume')}>
              Continue
            </button>
          )}
          {!ended && (
            <button className="browser-stop" onClick={() => act('stop')}>
              Stop
            </button>
          )}
          <button
            ref={toggle}
            aria-expanded={open}
            disabled={busy}
            title="Show task details and results"
            onClick={() => setExpanded(open ? null : task.task_id)}
          >
            {results.length ? 'Results ' + results.length : 'Details'}
          </button>
        </div>
      )}
      <div className="grow browser-body">
        {children}
        {open && (
          <section className="browser-detail">
            <div className="row">
              <strong className="grow">Task details</strong>
              <Tool label="Close task details" name="x" run={busy ? null : close} />
            </div>
            <div className="grow browser-detail-content">
              {Object.entries({
                name: 'Task',
                step: 'Step',
                waiting: 'Waiting',
                user_action: 'Your action',
              }).map(
                ([key, label]) =>
                  details[key] && (
                    <div key={key}>
                      <strong>{label}: </strong>
                      <bdi>{details[key]}</bdi>
                    </div>
                  ),
              )}
              <strong>Results</strong>
              {results.map((item) => {
                const available =
                  item.complete &&
                  downloads?.some((d) => d.id === item.download_id && d.status === 'Complete')
                const file = (command) => run('download', { command, download: item.download_id })
                return (
                  <div className="browser-result" key={item.key}>
                    <strong>{item.title}</strong>
                    <details>
                      <summary>Details</summary>
                      <bdi>{item.detail}</bdi>
                    </details>
                    {item.related && <button className="related-tab" onClick={() => run('related', { key: item.key })}>
                      Open related tab
                    </button>}
                    {available && (
                      <div className="row">
                        <button onClick={() => file('open')}>Open file</button>
                        <button onClick={() => file('reveal')}>Open folder</button>
                      </div>
                    )}
                  </div>
                )
              })}
              {ended && (
                <button className="clear-task" disabled={busy} onClick={() => act('clear')}>
                  Clear task display
                </button>
              )}
            </div>
          </section>
        )}
      </div>
    </>
  )
}

export function Browser({ tab, ui, pane, covered }) {
  const { id } = tab,
    box = useRef(),
    field = useRef()
  useView(id)
  const current = browserState.get(id) || {}
  // Pop-ups need a recent click or key press in the page; say when one was refused.
  useEffect(() => {
    if (current.popupBlocked) ui.toast('Pop-up blocked. Click the link again to open it.')
  }, [current.popupBlocked])
  const [expanded, setExpanded] = useState(null)
  const [cookieScope, setCookieScope] = useState(null)
  const [localPreview, previewFile] = useState(null)
  function choosePreview(file) {
    service({ op: 'previewDocument', id, file }).then(previewFile).catch(e => setError(e.message))
  }
  const [pendingTool, setPendingTool] = useState(null)
  useEffect(() => {
    setCookieScope(null)
  }, [current.url, current.crashed, covered])
  const callTool = (action, extra = {}) =>
    service({ op: 'browser', id, window: ui.windowKey, action, ...extra })
  const importCookies = async () => {
    try {
      setCookieScope(await callTool('importCookies'))
    } catch (e) {
      setError(e.message)
    }
  }
  const taskId = current.task?.task_id
  const blank = !current.url || current.url === 'about:blank'
  const placeholder = blank && !current.popupDocument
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
      if (e.detail.command === 'restoreAddress') {
        field.current.value = e.detail.url === 'about:blank' ? '' : e.detail.url
        setError('')
      }
      if (e.detail.command === 'address') field.current.select()
      if (e.detail.command === 'search') openSearch()
      if (e.detail.command === 'openLink')
        send({ op: 'surface', pane: pane.id, kind: 'browser', value: e.detail.url })
    }
    window.addEventListener('browser-key', key)
    return () => window.removeEventListener('browser-key', key)
  }, [id, pane.id])
  useEffect(
    () => () => {
      if (search) run('search')
    },
    [id, search],
  )
  const [error, setError] = useState('')
  const run = (action, extra = {}) =>
    service({ op: 'browser', id, window: ui.windowKey, action, ...extra }).catch((e) => {
      setError(e.message)
    })
  useEffect(() => {
    if (current.url && field.current !== ui.document.activeElement)
      field.current.value = current.url === 'about:blank' ? '' : current.url
  }, [current.url])
  useLayoutEffect(() => {
    run('syncTask')
    return () => {
      run('hide')
    }
  }, [id, ui.windowKey])
  useLayoutEffect(() => {
    const el = box.current,
      view = el.ownerDocument.defaultView
    if (localPreview) {
      run('hide')
      return
    }
    if (covered) {
      if (!ui.dialogOpen || placeholder) {
        run('hide')
        return
      }
      return showUnderlay(el, run, id)
    }
    function position() {
      const r = el.getBoundingClientRect()
      const [x, y, width, height] = [r.x, r.y, r.width, r.height].map(Math.round)
      setCompact(width < 560)
      run('bounds', {
        bounds: { x, y, width, height },
        url: tab.kind.initial_url,
        blank: placeholder,
      })
    }
    const observer = new view.ResizeObserver(position)
    observer.observe(el)
    view.addEventListener('resize', position)
    position()
    return () => {
      observer.disconnect()
      view.removeEventListener('resize', position)
    }
    // Synchronize native bounds during this commit. ResizeObserver callbacks
    // can be throttled while a window is in the background.
  }, [
    id,
    covered,
    ui.dialogOpen,
    ui.windowKey,
    ui.panels,
    placeholder,
    taskId,
    expanded,
    search,
    cookieScope,
    localPreview,
    current.feedback,
  ])
  useEffect(() => {
    if (covered || !pendingTool) return
    // The menu covers the native view; wait for its bounds to be restored first.
    setPendingTool(null)
    run(pendingTool)
  }, [covered, pendingTool])
  return (
    <div
      className="web-pane"
      onKeyDown={(e) => {
        if (composing(e)) return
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
          // The main process reads typed text as GTK's normalize_uri does.
          setError('')
          field.current.blur()
          if (/^(file:|\/|~\/|\.{1,2}\/|[A-Za-z]:[\\/])/i.test(field.current.value.trim()))
            return choosePreview(field.current.value.trim())
          run('navigate', { input: field.current.value })
        }}
      >
        <Tool label="Back" name="back" run={current.back ? () => run('back') : null} />
        <Tool
          label="Forward"
          name="rightArrow"
          run={current.forward ? () => run('forward') : null}
        />
        <Tool label="Reload" title={'Reload (' + modifier + '+R)'} name="reset" run={() => run('reload')} />
        <input
          aria-label="Address"
          ref={field}
          placeholder="Enter URL"
          defaultValue={blank ? '' : current.url}
          onFocus={(e) => e.target.select()}
        />
        <Tool label="Import cookies for this site" name="import" run={blank ? null : importCookies} />
        {zoom !== 100 && (
          <button
            type="button"
            aria-label="Reset page zoom"
            title={'Reset page zoom (' + modifier + '+0)'}
            onClick={() => run('reset')}
          >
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
              ['Preview local document…', () => choosePreview()],
              ['Find in page', openSearch, modifier + '+F'],
              [
                'Request a change to a page element',
                blank ? null : () => setPendingTool('pickElement'),
              ],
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
              if (e.key === 'Enter' && !composing(e)) {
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
      {current.crashed && (
        <span role="alert" className="warning">
          This page crashed. Reload to try again.
        </span>
      )}
      {error && <span className="warning">{error}</span>}
      {localPreview && <Preview {...localPreview} id={tab.id} close={() => previewFile(null)} />}
      {cookieScope && (
        <CookieImport
          key={cookieScope.token}
          scope={cookieScope}
          call={callTool}
          persistent={cookieScope.persistent}
          close={() => {
            run('cancelCookies')
            setCookieScope(null)
          }}
        />
      )}
      {current.feedback && <ElementFeedback feedback={current.feedback} call={callTool} ui={ui} />}
      <BrowserTask
        expanded={expanded}
        setExpanded={setExpanded}
        task={current.task}
        run={run}
        downloads={current.downloads}
      >
        <div className="grow web-content" ref={box}>
          {placeholder && (
            <div className="blank-page">
              <img src="dist/flowmux.svg" alt="Flowmux" />
            </div>
          )}
        </div>
      </BrowserTask>
    </div>
  )
}
const editorURL = new URL('dist/editor/index.html', window.location.href)
let editorEpoch = 0
const closing = new Map()
export async function finishEditors(tabs, choice) {
  const entries = tabs.filter((t) => {
    const view = docs.get(t.id)
    return t.kind.type === 'editor' && (view?.initialized || view?.dirty)
  })
  const results = await Promise.all(
    entries.map(async ({ id }) => {
      const view = docs.get(id)
      await view.flush?.()
      if (view !== docs.get(id)) throw Error('Editor changed during synchronization.')
      return new Promise((resolve, reject) => {
        const request = crypto.randomUUID()
        const timer = setTimeout(() => {
          closing.delete(request)
          reject(Error('Could not synchronize editor changes.'))
        }, 10000)
        closing.set(request, (event) => {
          clearTimeout(timer)
          closing.delete(request)
          if (event.warning) return reject(Error(event.warning))
          if (choice !== 'check' && event.dirty)
            return reject(Error('There are still unsaved changes.'))
          resolve(event.files)
        })
        send({ op: 'editor', id, epoch: view.epoch, action: 'finish', request, choice })
      })
    }),
  )
  return [...new Set(results.flat())]
}
export function editorEvent(event) {
  const view = docs.get(event.editor)
  if (!view || event.epoch !== view.epoch) return
  if (typeof event.dirty === 'boolean') view.dirty = event.dirty
  view.deliver?.(event)
  if (event.request) closing.get(event.request)?.(event)
}
const markdownFile = /\.(md|markdown|mdown)$/i
// Open in preview even when the link has no heading.
export const readerFiles = new Map()
export function Editor({ tab, ui, hidden }) {
  const { id } = tab
  const frame = useRef(),
    current = useRef(ui)
  current.current = ui
  const [preview, showPreview] = useState(null)
  const [vector, setVector] = useState()
  const [wordWrap, setWordWrap] = useState(() => docs.get(id)?.wordWrap ?? false)
  const [image, setImage] = useState()
  const [name, setName] = useState('')
  const [error, fail] = useState('')
  const [stopped, stop] = useState(false)
  const file = tab.kind.session?.active_file || ''
  // Pictures that the text editor cannot open. A .lottie file is an archive.
  const picture = /\.(png|jpe?g|gif|webp|bmp|lottie)$/i.test(file)
  const mount = useRef()
  // Reloading the frame mounts the editor again and starts a new worker.
  const reload = () => {
    if (frame.current) frame.current.src = frame.current.src
  }
  const retry = () => {
    send({ op: 'editor', id, epoch: docs.get(id)?.epoch ?? 0, action: 'retry' })
    stop(false)
    fail('')
    reload()
  }
  // Follow the file while its picture is on screen. Text keeps the slower poll below.
  const live = !hidden && !ui.suspended && (picture || !!(preview && vector))
  useEffect(() => {
    if (!live) return
    const watch = crypto.randomUUID()
    let closed, loading, again
    async function load() {
      if (loading) return (again = true)
      loading = true
      do {
        again = false
        try {
          const data = await service({ op: 'image', id })
          if (closed) return
          setImage(data)
          fail('')
        } catch (e) {
          if (closed) return
          fail(e.message)
        }
      } while (again)
      loading = false
    }
    // The editor reloads the file, unless it has unsaved changes to keep.
    const update = picture ? load : () => mount.current?.refresh()
    const changed = (e) => e.detail === watch && update()
    window.addEventListener('folder-changed', changed)
    service({ op: 'watchFile', id, watch })
      .catch(() => {}) // Without a watcher this still shows the current file.
      .then(() => !closed && update())
    return () => {
      closed = true
      window.removeEventListener('folder-changed', changed)
      service({ op: 'unwatchFolder', watch }).catch(() => {})
    }
  }, [id, live, picture, file])
  useLayoutEffect(() => () => mount.current?.dispose(), [id])
  useLayoutEffect(() => {
    if (hidden) {
      mount.current?.sync()
      return
    }
    mount.current?.poll()
    if (!preview && frame.current)
      frame.current.contentWindow.flowmuxEditorHost?.resume(frame.current.closest('.focused') && !ui.popup)
  }, [hidden])
  useEffect(() => {
    if (hidden || picture || ui.suspended) return
    const timer = setInterval(() => mount.current?.poll(), 1600)
    return () => clearInterval(timer)
  }, [hidden, picture, ui.suspended])
  const attach = () => {
    mount.current?.dispose()
    const epoch = ++editorEpoch
    const child = frame.current.contentWindow
    // Monaco stops the keys it handles. Others reach the window shortcuts, as
    // GTK's accelerators work over the editor.
    if (!child.flowmuxShortcuts) {
      child.flowmuxShortcuts = true
      child.addEventListener('keydown', (e) => {
        if (e.defaultPrevented || composing(e)) return
        if (!e.ctrlKey && !e.metaKey && !e.altKey && !/^F\d+$/.test(e.key)) return
        const { key, code, ctrlKey, altKey, shiftKey, metaKey } = e
        const replay = new KeyboardEvent('keydown', {
          key,
          code,
          ctrlKey,
          altKey,
          shiftKey,
          metaKey,
          bubbles: true,
          cancelable: true,
        })
        frame.current?.dispatchEvent(replay)
        if (replay.defaultPrevented) e.preventDefault()
      })
    }
    const emit = (message) =>
      child.flowmuxEditorHost.receive({ protocolVersion: 1, surfaceId: id, ...message })
    const request = (action, raw) => send({ op: 'editor', id, epoch, action, raw })
    const files = new Map()
    let active
    function remember(doc) {
      // A half-written animation is still one.
      const vector = vectorType(doc.name, doc.content) || files.get(doc.id)?.vector
      // Retain text only for previews. Keep everything else
      // in Monaco and the native document service.
      files.set(doc.id, {
        id: doc.id,
        name: doc.name,
        version: doc.version,
        externalChange: doc.externalChange,
        vector,
        content: vector || markdownFile.test(doc.name) ? doc.content : undefined,
      })
    }
    const pending = new Map()
    let flushId = 2
    const previous = docs.get(id)
    const view = {
      epoch,
      dirty: previous?.dirty || false,
      previewId: previous?.previewId,
      reading: previous?.reading,
      wordWrap,
    }
    view.visibleLines = () =>
      Array.from(child.document?.querySelectorAll('.view-line') || [])
        .slice(0, 32)
        .map((line) => line.textContent.slice(0, 120))
        .join('\n')
    docs.set(id, view)
    const select = (key) => {
      active = key
      const doc = files.get(key)
      setName(doc?.name || '')
      setVector(doc?.vector)
      // A document reopened with broken text may no longer count as a picture.
      const drawable = doc?.vector || markdownFile.test(doc?.name)
      showPreview(drawable && view.previewId === key ? doc : null)
    }
    child.webkit = {
      messageHandlers: {
        flowmuxEditor: {
          postMessage(raw) {
            if (view !== docs.get(id)) return
            const m = JSON.parse(raw)
            if (m.surfaceId !== id) return
            if (m.type === 'native_edit_requested') {
              if (m.action === 'copy' && typeof m.text === 'string') window.flowmux.copy(m.text)
              if (m.action === 'paste') window.flowmux.paste()
              return
            }
            if (m.type === 'close_tab_requested') return current.current.closeEditor(id)
            if (m.type === 'focus_direction_requested')
              return current.current.focusDirection(m.direction, id)
            if (m.type === 'active_document_changed') select(m.documentId)
            if (m.type === 'document_dirty' || m.type === 'document_changed') view.dirty = true
            if (m.type === 'document_changed' || m.type === 'save_requested') {
              const file = files.get(m.documentId)
              if (file?.content !== undefined) file.content = m.content
            }
            if (m.type === 'flush_completed') {
              if (m.error) fail(m.error)
              pending.get(m.requestId)?.(m.error)
              return
            }
            request('message', raw)
          },
        },
      },
    }
    view.deliver = (event) => {
      if (event.warning) fail(event.warning)
      // GTK reloads a crashed editor a few times, then offers Retry Editor.
      if (event.restart) reload()
      if (event.stopped) stop(true)
      if (event.snippet) current.current.addSnippet(id, event.snippet)
      for (const m of event.messages || []) {
        if (m.type === 'initialize_editor') {
          view.initialized = true
          files.clear()
          m.documents.forEach(remember)
          if (readerFiles.has(file) && files.has(m.activeDocumentId)) {
            view.previewId = m.activeDocumentId
            files.get(view.previewId).fragment = readerFiles.get(file)
            if (readerFiles.get(file)) view.reading = undefined
            readerFiles.delete(file)
          } else if (!previous?.initialized && !revealLines.has(file) && files.get(m.activeDocumentId)?.vector)
            // A picture opens as one. Later the tab keeps the view chosen by the user.
            view.previewId = m.activeDocumentId
          select(m.activeDocumentId)
        }
        if (m.document) {
          remember(m.document)
          select(m.document.id)
        }
        if (m.type === 'document_disk_status' || m.type === 'save_completed') {
          const doc = files.get(m.documentId)
          if (doc) {
            const externalChange = m.type === 'document_disk_status' && m.status !== 'unchanged'
            files.set(m.documentId, { ...doc, externalChange })
            if (m.documentId === active) select(active)
          }
        }
        if (m.type === 'set_active_document') select(m.documentId)
        if (m.type === 'close_document') files.delete(m.documentId)
        emit(m)
        if (m.type === 'initialize_editor' && revealLines.has(file)) {
          const doc = m.documents.find(item => item.id === active)
          const line = revealLines.get(file)
          revealLines.delete(file)
          if (doc) emit({ type: 'reveal_range', documentId: active, documentVersion: doc.version,
            line, column: 0, length: 0 })
        }
      }
    }
    view.flush = () =>
      new Promise((resolve, reject) => {
        const requestId = ++flushId
        const done = (error) => {
          clearTimeout(timeout)
          pending.delete(requestId)
          if (error) reject(Error(error))
          else resolve()
        }
        const timeout = setTimeout(() => done('Editor did not acknowledge all changes.'), 10000)
        pending.set(requestId, done)
        emit({ type: 'flush_changes', requestId })
      })
    mount.current = {
      poll() {
        if (view.initialized && !current.current.suspended) request('poll')
      },
      sync() {
        if (child.flowmuxEditorHost) emit({ type: 'flush_changes', requestId: 2 })
      },
      toggleWordWrap: child.flowmuxEditorHost.bindWordWrap(wordWrap, (enabled) => {
        view.wordWrap = enabled
        setWordWrap(enabled)
      }),
      async refresh() {
        try {
          await view.flush()
          if (view.deliver) request('refresh')
        } catch (e) {
          if (view.deliver) fail(e.message)
        }
      },
      togglePreview() {
        if (view.previewId === active) view.previewId = undefined
        else {
          emit({ type: 'flush_changes', requestId: 1 })
          view.previewId = active
        }
        select(active)
      },
      dispose() {
        view.lastLines = view.visibleLines?.()
        delete view.visibleLines
        this.sync()
        for (const done of pending.values()) done('Editor closed during synchronization.')
        delete view.flush
        delete view.deliver
      },
    }
    request('mount')
    appearance(child, current.current.options, id)
  }
  useEffect(() => {
    const child = frame.current?.contentWindow
    if (child?.flowmuxEditorHost) appearance(child, ui.options, id)
  }, [ui.options])
  const markdown = markdownFile.test(name)
  async function openMarkdownFile(href, pane) {
    const [target, fragment] = href.split(/(?=#)/, 2)
    const path = decodeURIComponent(target.split('?')[0])
    const file = await service({ op: 'markdownFile', id, path })
    if (!frame.current?.isConnected || frame.current.hidden) return
    if (markdownFile.test(file)) readerFiles.set(file, fragment)
    else if (/^#L[1-9]\d*/.test(fragment)) revealLines.set(file, parseInt(fragment.slice(2), 10) - 1)
    send({ op: 'surface', pane, kind: 'editor', value: file })
  }
  // Never start an inactive editor when the pane is rebuilt or moved.
  if (hidden && (picture || !mount.current)) return null
  return (
    <>
      {!hidden && error && (
        <button className="warning" onClick={() => fail('')}>
          {error}
        </button>
      )}
      {!hidden && stopped && (
        <div className="row md-actions">
          <button type="button" onClick={retry}>
            Retry Editor
          </button>
        </div>
      )}
      {picture ? (
        <div className="image-view">
          {image &&
            (/\.lottie$/i.test(file) ? (
              <VectorPreview source={image} lottie title={tab.title} />
            ) : (
              <img src={image} alt={tab.title} />
            ))}
        </div>
      ) : (
        <>
          {!hidden && name && (
            <div className="row md-actions">
              <FilePath file={file} />
              {preview?.externalChange && <span>File changed on disk. Select Edit to review.</span>}
              {!preview && (
                <Tool
                  name="wrap"
                  label="Word wrap"
                  pressed={wordWrap}
                  run={stopped ? null : () => mount.current.toggleWordWrap()}
                />
              )}
              <Tool
                name="refresh"
                label="Refresh document"
                run={stopped ? null : () => mount.current.refresh()}
              />
              {(markdown || vector) && (
                <button
                  type="button"
                  className={preview ? 'highlight' : ''}
                  onClick={() => mount.current.togglePreview()}
                >
                  {preview ? 'Edit' : markdown ? 'Markdown Preview' : 'Image Preview'}
                </button>
              )}
            </div>
          )}
          {/* The sandbox accepts one message per load. */}
          {markdown && preview && (
            <MarkdownFrame
              key={preview.id + ':' + preview.version}
              className="editor markdown"
              hidden={hidden}
              id={id}
              source={preview.content}
              fragment={preview.fragment}
              at={docs.get(id)?.reading?.[preview.id]}
              onRead={(at) => {
                const view = docs.get(id)
                if (view) view.reading = { [preview.id]: at }
              }}
              openFile={openMarkdownFile}
              onError={fail}
            />
          )}
          {/* Unmounted while hidden, which also stops an animation. */}
          {vector && preview && !hidden && (
            <div className="image-view">
              <VectorPreview source={preview.content} lottie={vector === 'lottie'} title={tab.title} />
            </div>
          )}
          <iframe
            hidden={hidden}
            style={{ display: preview ? 'none' : undefined }}
            ref={frame}
            className="editor"
            src={editorURL.href + '?surface=' + id}
            title={tab.title}
            onLoad={attach}
          />
        </>
      )}
    </>
  )
}
// An input keeps its selection when a drag leaves it, and scrolls a long path.
function FilePath({ file }) {
  const field = useRef()
  // Show the end when the pane is narrow: that is where the file name is.
  const showName = () => (field.current.scrollLeft = field.current.scrollWidth)
  useLayoutEffect(() => {
    const resize = new ResizeObserver(showName)
    resize.observe(field.current)
    return () => resize.disconnect()
  }, [file])
  return (
    <input
      ref={field}
      className="file-path"
      aria-label="File path"
      readOnly
      value={file}
      onBlur={showName}
    />
  )
}
function VectorPreview({ source, lottie, title }) {
  const box = useRef(),
    renderer = useRef()
  const [error, fail] = useState('')
  function start() {
    const host = box.current
    const canvas = host.ownerDocument.createElement('canvas')
    host.appendChild(canvas)
    const target = canvas.transferControlToOffscreen()
    const worker = new Worker('dist/vector-worker.js', { type: 'module', name: 'ThorVG' })
    const observer = new ResizeObserver(([entry]) => {
      const { inlineSize: width, blockSize: height } = entry.devicePixelContentBoxSize[0]
      if (width && height) worker.postMessage({ width, height })
    })
    const dispose = () => {
      renderer.current = null
      observer.disconnect()
      worker.terminate()
      canvas.remove()
    }
    worker.onerror = (event) => {
      dispose()
      fail('Could not render preview: ' + event.message)
    }
    const view = { worker, dispose, version: 0 }
    worker.onmessage = ({ data }) => {
      // The answer to an older version must not end a renderer that has a newer one.
      if (data.version < view.version) return
      if (data.error && !data.kept) dispose()
      fail(
        data.error &&
          'Could not render preview: ' + data.error + (data.kept ? '. Showing the last working version.' : ''),
      )
    }
    worker.postMessage({ target }, [target])
    observer.observe(host, { box: 'device-pixel-content-box' })
    return view
  }
  // Keep the worker and canvas between versions, so an edit replaces the
  // picture in place instead of starting ThorVG and loading its font again.
  useEffect(() => {
    const view = (renderer.current ??= start())
    view.worker.postMessage({ source, lottie, version: ++view.version })
  }, [source, lottie])
  useEffect(() => () => renderer.current?.dispose(), [])
  return (
    <>
      {error && <div className="warning">{error}</div>}
      <div className="vector-preview" ref={box} role="img" aria-label={title} />
    </>
  )
}
// GTK's editor_appearance: the terminal theme's colors.
function appearance(child, opt, id) {
  const colors = palette(opt)
  child.flowmuxEditorHost.receive({
    surfaceId: id,
    protocolVersion: 1,
    type: 'set_appearance',
    appearance: {
      dark: !lightTheme(opt),
      background: colors.background,
      foreground: colors.foreground,
      cursor: colors.cursor,
      // Without a theme selection color, GTK uses the text color at 28%.
      selectionBackground: colors.selectionBackground || colors.foreground + '47',
      selectionForeground: colors.selectionForeground || colors.foreground,
      minimapEnabled: opt.editor_minimap_enabled !== false,
      fontFamily: opt.font_family || 'monospace',
      // Monaco accepts 4 to 96 CSS pixels. Chromium applies page zoom once.
      fontSize: Math.min(
        96,
        Math.max(4, terminalPixels(opt.font_size ?? 12, opt.zoom_percent, window.flowmux.platform)),
      ),
    },
  })
}
