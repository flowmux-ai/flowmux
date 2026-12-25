// SPDX-License-Identifier: GPL-3.0-or-later
const { randomUUID } = require('node:crypto')
const { claudeWork } = require('./work.cjs')
const { questions, promptQueue } = require('./prompts.cjs')
const { createsPull, createdPulls } = require('./github-links.cjs')
function permission(request) {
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
  const detail = JSON.stringify(input, null, 2)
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
  let text = detail
  if (Array.isArray(rules) && rules.length) {
    const info = JSON.stringify(rules, null, 2)
    if (detail.length + info.length <= 32768) {
      text += '\n\nAlways allow\n' + info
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
  return { title: 'Allow ' + name, detail: text, request: detail, choices, once }
}
function content(text, images = []) {
  const items = images.map((data) => ({
    type: 'image',
    source: { type: 'base64', media_type: 'image/png', data },
  }))
  if (text.trim() || !items.length) items.unshift({ type: 'text', text })
  return items
}
function claude(child, { resume, input, settings = {}, autoAllow }, emit, finish, parse) {
  let used,
    thread = resume
  const start = randomUUID()
  const pendingPulls = new Set()
  const visibleTools = new Set()
  const tasks = new Map()
  // When a background agent finishes after the last model request, Claude starts
  // another turn to report on it. Keep the process until that turn's result, but
  // stop waiting if it does not start. A steer still queued at a result is
  // answered the same way.
  let idle = false,
    reported = false,
    followUp,
    steers = 0,
    spent
  function task(event) {
    const id = event.tool_use_id
    if (event.subtype === 'task_started' && id && event.task_id &&
        ['local_agent', 'local_workflow', undefined].includes(event.task_type)) {
      const entry = { id, task: event.task_id, background: !!event.is_backgrounded, started: Date.now() }
      tasks.set(entry.task, entry)
      emit({ work: { ...entry, kind: 'agent', running: true,
        ...(visibleTools.has(id) ? {} : { title: 'Agent · ' + (event.description || 'Task'), detail: '' }) } })
      return
    }
    const entry = tasks.get(event.task_id) || [...tasks.values()].find(item => item.id === id)
    if (!entry) return
    const status = event.status || event.patch?.status
    const ended = event.subtype === 'task_notification' || ['stopped', 'killed', 'failed', 'completed'].includes(status)
    if (event.is_backgrounded || event.patch?.is_backgrounded) entry.background = true
    if (ended) {
      tasks.delete(entry.task)
      visibleTools.delete(entry.id)
    }
    emit({ work: { ...entry, running: !ended, failed: status === 'failed',
      activity: event.description || event.summary, tokens: event.usage?.total_tokens,
      ...(ended ? { output: String(event.summary || status || ''), duration: Date.now() - entry.started,
        interrupted: ['stopped', 'killed'].includes(status) ? 'Stopped' : undefined } : {}) } })
    if (ended && entry.background && !['stopped', 'killed'].includes(status)) reported = true
    if (idle && !tasks.size) awaitFollowUp()
  }
  function awaitFollowUp() {
    clearTimeout(followUp)
    if (!reported && !steers) return end()
    followUp = setTimeout(end, 10000)
  }
  let ready = false,
    received = false,
    done = false
  const send = (data) => {
    if (!done && child.stdin.writable) child.stdin.write(JSON.stringify(data) + '\n')
  }
  const reply = (id, fields) =>
    send({ type: 'control_response', response: { request_id: id, ...fields } })
  const queue = promptQueue(
    'claude',
    emit,
    (id, response) => reply(id, { subtype: 'success', response }),
    autoAllow,
  )
  const timer = setTimeout(() => end('Claude did not initialize'), 30000)
  function dispose() {
    done = true
    clearTimeout(timer)
    clearTimeout(followUp)
    queue.clear()
  }
  function end(reason) {
    if (done) return
    dispose()
    finish(reason)
  }
  function steer(text, images, reply) {
    if (!ready || !thread || done || !child.stdin.writable)
      throw Error('Claude is not ready for more input.')
    const packet = {
      type: 'user',
      message: { role: 'user', content: content(text, images) },
      parent_tool_use_id: null,
      session_id: thread,
    }
    // Claude stream-json has no turn/steer acknowledgement. As in the GTK
    // runtime, a successful stdin write means dispatched, not completed.
    steers++
    child.stdin.write(JSON.stringify(packet) + '\n', (err) => reply(err ? 'unknown' : 'accepted'))
  }
  function receive(event) {
    if (done || !event) return
    const { type, request_id: id, request, response } = event
    if (!ready && type === 'control_response' && response?.request_id === start) {
      if (response.subtype !== 'success')
        return end(response.error || 'Claude initialization failed')
      ready = true
      clearTimeout(timer)
      if (Array.isArray(response.response?.commands))
        emit({ commands: require('./chat-commands.cjs').catalog(response.response.commands) })
      if (settings.connectOnly) return end()
      send({
        type: 'user',
        message: { role: 'user', content: content(input, settings.images) },
        parent_tool_use_id: null,
        session_id: resume || '',
      })
      // Release base64 data while the answer streams.
      delete settings.images
      return
    }
    if (type === 'rate_limit_event') {
      emit({ limit: require('./chat-limit.cjs').claudeLimit(event.rate_limit_info) })
      return
    }
    if (type === 'control_cancel_request') return queue.remove(id)
    if (type === 'control_request') {
      if (typeof id !== 'string' || !id || queue.has(id)) return end('Invalid Claude request ID')
      const prompt = ready && request && permission(request)
      if (!prompt)
        return reply(id, { subtype: 'error', error: 'Request unavailable in Flowmux Chat' })
      if (!queue.add(id, prompt))
        reply(id, { subtype: 'error', error: 'Too many requests are waiting for approval' })
      return
    }
    if (!ready) return
    if (type === 'system' && event.subtype?.startsWith('task_')) return task(event)
    // A requested compaction ends with an empty result, so report it as Codex does.
    if (type === 'system' && event.subtype === 'compact_boundary' && event.compact_metadata?.trigger === 'manual')
      return emit({ text: 'Conversation compacted.' })
    // Each model request already includes the agents that finished before it.
    if (
      !event.parent_tool_use_id &&
      ((type === 'system' && event.status === 'requesting') ||
        (idle &&
          (['assistant', 'stream_event'].includes(type) ||
            (type === 'system' && event.subtype === 'init'))))
    ) {
      idle = reported = false
      clearTimeout(followUp)
    }
    if (type === 'user' && event.isReplay === true && event.parent_tool_use_id == null) {
      if (received && steers) steers--
      received = true
      if (require('./fork.cjs').uuid.test(event.uuid)) emit({ filesFrom: event.uuid })
      return
    }
    if (Array.isArray(event.message?.content)) {
      for (const part of event.message.content) {
        const work = claudeWork(type, part, event.parent_tool_use_id)
        if (work?.running) visibleTools.add(work.id)
        else if (work) {
          const entry = [...tasks.values()].find(t => t.id === work.id)
          if (entry?.background) continue
          if (entry) tasks.delete(entry.task)
        }
        if (work && (work.running || visibleTools.delete(work.id))) {
          emit({ work })
          if (!work.running && !work.failed && Array.isArray(part.content))
            for (const block of part.content)
              if (block?.type === 'image' && block.source?.type === 'base64')
                emit({ image: { data: block.source.data, mimeType: block.source.media_type } })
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
          if (pulls.length) emit({ pulls })
        }
      }
    }
    if (type === 'assistant' && !event.parent_tool_use_id && event.uuid)
      emit({ checkpoint: event.uuid })
    const msg = parse('claude', event)
    if (msg?.used) {
      used = msg.used
      return
    }
    // Each result counts only its own tokens; the cost already covers the process.
    if (type === 'result' && msg?.usage) {
      if (spent)
        for (const key of ['input_tokens', 'output_tokens']) msg.usage[key] += spent[key]
      spent = msg.usage
    }
    // A resumed session first reports background commands that ended with the
    // previous process. That result does not answer the submitted prompt.
    if (type === 'result' && !event.is_error && !received && event.origin?.kind === 'task-notification') {
      if (msg?.text) emit({ text: msg.text })
      return
    }
    if (type === 'result' && used) {
      const window = Object.values(event.modelUsage || {}).reduce(
        (max, m) => (Number.isSafeInteger(m?.contextWindow) ? Math.max(max, m.contextWindow) : max),
        0,
      )
      if (window) emit({ context: { used, window } })
    }
    if (msg?.sessionId && type === 'system') {
      thread = msg.sessionId
      emit({ ...msg, steerReady: true })
    } else if (msg) emit(msg)
    if (type === 'result' && !event.is_error) {
      const running = [...tasks.values()].some((t) => t.background)
      if (running || reported || steers) {
        idle = true
        emit({
          activity: running ? 'Waiting for background agents…' : 'Waiting for the final answer…',
          steerReady: false,
        })
        if (!running) awaitFollowUp()
        return
      }
    }
    if (type === 'result')
      end(event.is_error ? event.result || event.errors?.join('\n') || 'Claude turn failed' : null)
  }
  send({
    type: 'control_request',
    request_id: start,
    request: { subtype: 'initialize', hooks: {} },
  })
  return {
    receive,
    stopTask(taskId) {
      if (done || !tasks.has(taskId) || !child.stdin.writable) throw Error('Agent is no longer running.')
      send({ type: 'control_request', request_id: randomUUID(), request: { subtype: 'stop_task', task_id: taskId } })
    },
    steer,
    answer: queue.answer,
    refreshPermissions: queue.refreshPermissions,
    dispose,
  }
}
module.exports = { claude, permission }
