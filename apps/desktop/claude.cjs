// SPDX-License-Identifier: GPL-3.0-or-later
const { randomUUID } = require('node:crypto')
const { claudeWork } = require('./work.cjs')
const { questions, promptQueue } = require('./prompts.cjs')
const { createsPull, createdPulls } = require('./github-links.cjs')
const text = (value) => (typeof value === 'string' && value.trim() ? value : '')
const lines = (prefix, value) => value && prefix + value.replace(/\n$/, '').replaceAll('\n', '\n' + prefix)
// The command, the file and its change, or the address, as GTK's approval_detail shows them.
// Input that this summary leaves out follows as JSON.
function describe(name, input) {
  const shown = { ...input }
  const take = (key) => {
    const value = text(shown[key])
    if (value) delete shown[key]
    return value
  }
  const parts = []
  if (name === 'Bash') {
    parts.push(take('description'))
    const command = take('command')
    parts.push(command && '$ ' + command)
    if (shown.run_in_background === false) delete shown.run_in_background
  } else if (name === 'Edit' || name === 'Write') {
    parts.push(take('file_path'))
    parts.push([lines('-', take('old_string')), lines('+', take('new_string') || take('content'))]
      .filter(Boolean).join('\n'))
    if (shown.replace_all === false) delete shown.replace_all
  } else if (name === 'WebFetch') parts.push(take('url'), take('prompt'))
  else if (name === 'WebSearch') parts.push(take('query'))
  else if (['Read', 'Glob', 'Grep'].includes(name))
    parts.push(take('pattern'), take('file_path'), take('path'))
  if (Object.keys(shown).length || !parts.some(Boolean)) parts.push(JSON.stringify(shown, null, 2))
  return parts
}
function permission(request, agent) {
  const { tool_name: name, input, permission_suggestions: rules } = request
  if (
    request.subtype !== 'can_use_tool' ||
    typeof name !== 'string' ||
    !name ||
    !input ||
    typeof input !== 'object' ||
    Array.isArray(input)
  )
    return
  const reason = text(request.decision_reason), blocked = text(request.blocked_path)
  const detail = [
    ...describe(name, input),
    reason && 'Reason: ' + reason,
    blocked && 'Needs access to: ' + blocked,
  ].filter(Boolean).join('\n\n')
    // An invisible character must not disguise what is approved.
    .replace(/[\u0000-\u0008\u000b-\u001f\u007f\u202a-\u202e\u2066-\u2069]/g,
      (c) => '\\u' + c.charCodeAt(0).toString(16).padStart(4, '0'))
  if (name === 'AskUserQuestion') return questions('claude', input.questions, input)
  const allow = { behavior: 'allow', updatedInput: input }
  const deny = { behavior: 'deny', message: 'The user declined the request.' }
  if (name === 'ExitPlanMode') {
    if (typeof input.plan !== 'string' || !input.plan.trim()) return
    return {
      title: "Approve Claude's plan?",
      detail: input.plan,
      markdown: true,
      choices: [
        ['Approve plan', allow],
        ['Keep planning', deny],
      ],
    }
  }
  const choices = [['Allow once', allow]]
  let body = detail
  if (Array.isArray(rules) && rules.length) {
    const info = JSON.stringify(rules, null, 2)
    if (detail.length + info.length <= 32768) {
      body += '\n\nAlways allow\n' + info
      choices.push(['Always allow', { ...allow, updatedPermissions: rules }])
    }
  }
  choices.push(['Deny', deny])
  const ordinary = [
    'Bash',
    'Read',
    'Write',
    'Edit',
    'MultiEdit',
    'Glob',
    'Grep',
    'NotebookEdit',
  ].includes(name)
  const once =
    ordinary && !input.dangerouslyDisableSandbox && request.blocked_path == null ? allow : undefined
  // The record of a decision shows the request without the offered rules.
  return { title: 'Allow ' + name + (agent ? ' · ' + agent : ''), detail: body, request: detail, choices, once }
}
function content(text, images = []) {
  const items = images.map((data) => ({
    type: 'image',
    source: { type: 'base64', media_type: 'image/png', data },
  }))
  if (text.trim() || !items.length) items.unshift({ type: 'text', text })
  return items
}
// The last lines a background command wrote, as much as its row shows.
function tail(file) {
  const fs = require('node:fs')
  let fd
  try {
    fd = fs.openSync(file, fs.constants.O_RDONLY | (fs.constants.O_NONBLOCK || 0))
    const { size } = fs.fstatSync(fd)
    const start = Math.max(0, size - 2048)
    const bytes = Buffer.alloc(size - start)
    const output = bytes.subarray(0, fs.readSync(fd, bytes, 0, bytes.length, start)).toString()
    // A cut at the start can split a character or a line.
    return (start ? output.slice(output.indexOf('\n') + 1) : output).trimEnd()
  } catch {
    return ''
  } finally {
    if (fd !== undefined) fs.closeSync(fd)
  }
}
// One process normally serves one turn. While background work runs, it stays for the next
// ones, and `automatic` opens a turn when Claude reports on that work or asks for a decision.
function claude(child, first, emit, finish, parse, { automatic, note, release } = {}) {
  const { resume, settings = {} } = first
  let thread = resume,
    used,
    turn
  const start = randomUUID()
  const pendingPulls = new Set()
  // Running tool calls, with the agent call each one belongs to.
  const calls = new Map()
  const tasks = new Map()
  // Settings of this process. The next turn sends only what differs.
  let current = settings
  const changes = new Set()
  // A resumed session reports the cost of all its earlier turns too.
  let total = resume ? settings.usageTotal?.cost : 0
  // When background work finishes after the last model request, Claude starts another
  // turn to report on it. Keep the process for that turn, but stop waiting if it does
  // not start. A steer still queued at a result is answered in the same turn.
  const reported = []
  let ready = false,
    done = false,
    followUp
  const show = (msg) => (turn ? turn.emit(msg) : note?.(msg))
  const working = () => [...tasks.values()].some((task) => task.background)
  const running = () => !done && (working() || reported.length > 0)
  function begin(context, emit, finish) {
    clearTimeout(followUp)
    turn = { context, emit, finish, before: total, steers: 0 }
  }
  function task(event) {
    const id = event.tool_use_id
    const shell = event.task_type === 'local_bash'
    if (event.subtype === 'task_started' && id && event.task_id &&
        (shell ? event.is_backgrounded === true
          : ['local_agent', 'local_workflow', undefined].includes(event.task_type))) {
      const entry = { id, task: event.task_id, background: !!event.is_backgrounded, started: Date.now() }
      tasks.set(entry.task, { ...entry, shell, name: event.description || 'Task' })
      const title = (shell ? 'Tool · ' : 'Agent · ') + (event.description || 'Task')
      show({ work: { ...entry, kind: shell ? 'tool call' : 'agent', running: true,
        ...(calls.has(id) ? {} : { title, detail: '' }) } })
      return
    }
    const entry = tasks.get(event.task_id) || [...tasks.values()].find(item => item.id === id)
    if (!entry) return
    const status = event.status || event.patch?.status
    // The notification that follows a command's last update has its output.
    const ended = event.subtype === 'task_notification' ||
      (!entry.shell && ['stopped', 'killed', 'failed', 'completed'].includes(status))
    if (event.is_backgrounded || event.patch?.is_backgrounded) entry.background = true
    if (ended) {
      tasks.delete(entry.task)
      calls.delete(entry.id)
    }
    const { name, shell: _, ...row } = entry
    show({ work: { ...row, running: !ended, failed: status === 'failed',
      activity: event.description || event.summary, tokens: event.usage?.total_tokens,
      ...(ended ? {
        output: [String(event.summary || status || ''), text(event.output_file) && tail(event.output_file)]
          .filter(Boolean).join('\n'),
        duration: Date.now() - entry.started,
        interrupted: ['stopped', 'killed'].includes(status) ? 'Stopped' : undefined } : {}) } })
    if (ended && entry.background && !['stopped', 'killed'].includes(status)) reported.push(name)
    if (!turn) settle()
  }
  // Between turns, the process stays only for background work and its report.
  function settle() {
    clearTimeout(followUp)
    if (done || working()) return
    if (!reported.length) return release?.()
    followUp = setTimeout(() => {
      reported.length = 0
      release?.()
    }, 10000)
  }
  const send = (data) => {
    if (!done && child.stdin.writable) child.stdin.write(JSON.stringify(data) + '\n')
  }
  const control = (request_id, request) => send({ type: 'control_request', request_id, request })
  const reply = (id, fields) =>
    send({ type: 'control_response', response: { request_id: id, ...fields } })
  const queue = promptQueue(
    'claude',
    (msg) => turn?.emit(msg),
    (id, response) => reply(id, { subtype: 'success', response }),
    () => !!turn?.context.autoAllow?.(),
  )
  const timer = setTimeout(() => end('Claude did not initialize'), 30000)
  begin(first, emit, finish)
  function dispose() {
    if (done) return
    done = true
    clearTimeout(timer)
    clearTimeout(followUp)
    clearTimeout(turn?.timer)
    queue.clear()
    for (const { id, background } of tasks.values())
      if (background) note?.({ work: { id, running: false, interrupted: 'Stopped' } })
    tasks.clear()
  }
  function end(reason, keep) {
    if (done || !turn) return
    const { finish } = turn
    clearTimeout(turn.timer)
    clearTimeout(followUp)
    queue.clear()
    if (!(keep || !reason) || !running()) dispose()
    turn = null
    finish(reason)
    if (!done) settle()
  }
  // A turn that only holds the requests of background work ends with the last answer.
  function settleApprovals() {
    if (turn?.approvals && !queue.size) end()
  }
  function submit() {
    const { input, settings = {} } = turn.context
    if (settings.connectOnly) return end()
    send({
      type: 'user',
      message: { role: 'user', content: content(input, settings.images) },
      parent_tool_use_id: null,
      session_id: thread || '',
    })
    // Release base64 data while the answer streams.
    delete settings.images
  }
  function next(context, emit, finish) {
    if (done || turn) throw Error('Claude is not ready for another turn.')
    begin(context, emit, finish)
    const { settings } = context
    const change = (request) => {
      const id = randomUUID()
      changes.add(id)
      control(id, request)
    }
    const model = (s) => s.model || 'default'
    if (model(settings) !== model(current)) change({ subtype: 'set_model', model: model(settings) })
    if (settings.effort && settings.effort !== current.effort)
      change({ subtype: 'apply_flag_settings', settings: { effortLevel: settings.effort } })
    const mode = (s) => (s.plan ? 'plan' : s.access || 'default')
    if (mode(settings) !== mode(current))
      change({ subtype: 'set_permission_mode', mode: mode(settings) })
    current = settings
    if (!changes.size) return submit()
    turn.timer = setTimeout(() => end('Claude did not apply the chat settings'), 30000)
  }
  function steer(text, images, reply) {
    if (!ready || !thread || done || !turn || turn.approvals || !child.stdin.writable)
      throw Error('Claude is not ready for more input.')
    const packet = {
      type: 'user',
      message: { role: 'user', content: content(text, images) },
      parent_tool_use_id: null,
      session_id: thread,
    }
    // Claude stream-json has no turn/steer acknowledgement. As in the GTK
    // runtime, a successful stdin write means dispatched, not completed.
    turn.steers++
    child.stdin.write(JSON.stringify(packet) + '\n', (err) => reply(err ? 'unknown' : 'accepted'))
  }
  // Ending the process would end its background work, so only the turn is stopped then.
  function interrupt() {
    if (!turn || !running()) return false
    if (turn.approvals) {
      queue.decline()
      return settleApprovals()
    }
    turn.emit({ approval: null, activity: 'Stopping…' })
    control(randomUUID(), { subtype: 'interrupt' })
    turn.stopping = true
    clearTimeout(turn.timer)
    turn.timer = setTimeout(() => end('Claude did not stop in time'), 12000)
  }
  // Claude opened a turn of its own, or background work needs a decision.
  function open(approvals) {
    const names = approvals ? '' : reported.splice(0).join(', ')
    const next = automatic?.(
      approvals ? 'Background work needs your answer'
        : names ? 'Background work finished · ' + names : 'Claude continued',
    )
    if (!next) return
    begin(next.context, next.emit, next.finish)
    turn.received = true
    turn.approvals = approvals
  }
  function receive(event) {
    if (done || !event) return
    const { type, request_id: id, request, response } = event
    const nested = event.parent_tool_use_id
    if (!ready && type === 'control_response' && response?.request_id === start) {
      if (response.subtype !== 'success')
        return end(response.error || 'Claude initialization failed')
      ready = true
      clearTimeout(timer)
      if (Array.isArray(response.response?.commands))
        turn.emit({ commands: require('./chat-commands.cjs').catalog(response.response.commands) })
      return submit()
    }
    if (type === 'control_response' && changes.delete(response?.request_id)) {
      if (response.subtype !== 'success')
        return end(response.error || 'Claude did not apply the chat settings')
      if (!changes.size && turn) {
        clearTimeout(turn.timer)
        submit()
      }
      return
    }
    if (type === 'control_response' && turn?.context_request && response?.request_id === turn.context_request) {
      const { totalTokens, maxTokens } = response.response || {}
      if (totalTokens >= 0 && maxTokens > 0)
        turn.emit({ context: { used: totalTokens, window: maxTokens } })
      return end(turn.reason, true)
    }
    if (type === 'rate_limit_event') {
      show({ limit: require('./chat-limit.cjs').claudeLimit(event.rate_limit_info) })
      return
    }
    if (type === 'control_cancel_request') {
      queue.remove(id)
      return settleApprovals()
    }
    if (type === 'control_request') {
      if (typeof id !== 'string' || !id || queue.has(id)) return end('Invalid Claude request ID')
      const owner = calls.get(calls.get(request?.tool_use_id)?.parent)
      const prompt = ready && request && permission(request, owner?.title)
      if (prompt && !turn) open(true)
      if (!prompt || !turn)
        return reply(id, { subtype: 'error', error: 'Request unavailable in Flowmux Chat' })
      if (!queue.add(id, prompt))
        reply(id, { subtype: 'error', error: 'Too many requests are waiting for approval' })
      return settleApprovals()
    }
    if (!ready) return
    if (type === 'system' && event.subtype?.startsWith('task_')) return task(event)
    const requesting = type === 'system' && event.status === 'requesting'
    const init = type === 'system' && event.subtype === 'init'
    if (!nested && (init || requesting)) {
      if (!turn && (init || reported.length)) open()
      if (turn) turn.approvals = false
    }
    if (turn && !nested) {
      if (type === 'system' && event.subtype === 'api_retry') {
        const { attempt, max_retries: most, error_status: status } = event
        turn.retry = true
        return turn.emit({ retry: 'retrying', activity: 'Retrying the request' +
          (attempt && most ? ' · attempt ' + attempt + ' of ' + most : '') +
          (status ? ' · API error ' + status : '') })
      }
      if (turn.retry && ['assistant', 'stream_event', 'result'].includes(type)) {
        turn.retry = false
        turn.emit({ retry: null, activity: '' })
      }
    }
    // A requested compaction ends with an empty result, so report it as Codex does.
    if (type === 'system' && event.subtype === 'compact_boundary' && event.compact_metadata?.trigger === 'manual') {
      if (turn) turn.compacted = true
      return show({ text: 'Conversation compacted.' })
    }
    // Each model request already includes the background work that finished before it.
    if (!nested && turn && (requesting || (turn.idle && (init || ['assistant', 'stream_event'].includes(type))))) {
      turn.idle = false
      reported.length = 0
      clearTimeout(followUp)
    }
    if (type === 'user' && event.isReplay === true && nested == null) {
      // Changing the model echoes a command of its own.
      if (!turn || changes.size || event.local_command_run) return
      if (turn.received && turn.steers) turn.steers--
      turn.received = true
      if (require('./fork.cjs').uuid.test(event.uuid)) turn.emit({ filesFrom: event.uuid })
      return
    }
    if (Array.isArray(event.message?.content)) {
      for (const part of event.message.content) {
        const work = claudeWork(type, part, nested)
        if (work?.running) calls.set(work.id, { title: work.title, parent: work.parent })
        else if (work) {
          const entry = [...tasks.values()].find(t => t.id === work.id)
          if (entry?.background) continue
          if (entry) tasks.delete(entry.task)
        }
        if (work && (work.running || calls.delete(work.id))) {
          show({ work })
          if (!work.running && !work.failed && Array.isArray(part.content))
            for (const block of part.content)
              if (block?.type === 'image' && block.source?.type === 'base64')
                show({ image: { data: block.source.data, mimeType: block.source.media_type } })
        }
        // What Claude writes before a tool call belongs to the answer too. The result
        // repeats only the last text.
        if (type === 'assistant' && !nested && part?.type === 'text' && text(part.text) && turn &&
            event.message.model !== '<synthetic>') {
          turn.text = part.text
          turn.emit({ text: part.text })
        }
        if (
          type === 'assistant' &&
          part?.type === 'tool_use' &&
          part.name === 'Bash' &&
          part.id &&
          createsPull(part.input?.command)
        )
          pendingPulls.add(part.id)
        if (
          type === 'user' &&
          part?.type === 'tool_result' &&
          pendingPulls.delete(part.tool_use_id) &&
          !part.is_error
        ) {
          const output = Array.isArray(part.content)
            ? part.content
                .filter((b) => b?.type === 'text')
                .map((b) => b.text)
                .join('\n')
            : part.content
          const pulls = createdPulls(output)
          if (pulls.length) show({ pulls })
        }
      }
    }
    if (!turn) return
    if (type === 'assistant' && !nested && event.uuid) turn.emit({ checkpoint: event.uuid })
    const msg = parse('claude', event)
    if (msg?.used) {
      used = msg.used
      return
    }
    if (type === 'result') {
      if (msg?.text && msg.text.trim() === turn.text?.trim()) delete msg.text
      // Each result counts only its own tokens, but the cost of the whole session.
      if (msg?.usage) {
        const { usage } = msg
        if (turn.spent)
          for (const key of ['input_tokens', 'output_tokens']) usage[key] += turn.spent[key]
        if (usage.cost !== undefined) {
          total = usage.cost
          if (turn.before === undefined) delete usage.cost
          // An older CLI starts each process at zero.
          else if (total >= turn.before) usage.cost = total - turn.before
          msg.usageTotal = { cost: total }
        }
        turn.spent = usage
      }
    }
    // A resumed session first reports background commands that ended with the
    // previous process. That result does not answer the submitted prompt.
    if (type === 'result' && !event.is_error && !turn.received && event.origin?.kind === 'task-notification') {
      if (msg?.text) turn.emit({ text: msg.text })
      return
    }
    if (type === 'result' && used) {
      const window = Object.values(event.modelUsage || {}).reduce(
        (max, m) => (Number.isSafeInteger(m?.contextWindow) ? Math.max(max, m.contextWindow) : max),
        0,
      )
      if (window) turn.emit({ context: { used, window } })
    }
    if (msg?.sessionId && type === 'system') {
      thread = msg.sessionId
      turn.emit({ ...msg, steerReady: !turn.stopping })
    } else if (msg) turn.emit(msg)
    if (type !== 'result') return
    if (turn.stopping) return end()
    if (!event.is_error && turn.steers) {
      turn.idle = true
      turn.emit({ activity: 'Waiting for the final answer…', steerReady: false })
      followUp = setTimeout(end, 10000)
      return
    }
    const reason = event.is_error ? event.result || event.errors?.join('\n') || 'Claude turn failed' : null
    if (!turn.compacted) return end(reason, true)
    // No later request reports how much context the compaction left.
    turn.reason = reason
    turn.context_request = randomUUID()
    control(turn.context_request, { subtype: 'get_context_usage' })
    turn.timer = setTimeout(() => end(reason, true), 3000)
  }
  control(start, { subtype: 'initialize', hooks: {} })
  return {
    receive,
    start: next,
    running,
    interrupt,
    stopTask(taskId) {
      if (done || !tasks.has(taskId) || !child.stdin.writable) throw Error('Agent is no longer running.')
      control(randomUUID(), { subtype: 'stop_task', task_id: taskId })
    },
    steer,
    answer(...args) {
      queue.answer(...args)
      settleApprovals()
    },
    refreshPermissions() {
      queue.refreshPermissions()
      settleApprovals()
    },
    dispose,
  }
}
module.exports = { claude, permission }
