// SPDX-License-Identifier: GPL-3.0-or-later
// One app-server per live Codex conversation. Keep RPC IDs and the exact replies in
// the main process. Renderers can answer only the current prompt for their tab.
const { promptQueue, questions } = require('./prompts.cjs')
const { createsPull, createdPulls } = require('./github-links.cjs')
const { randomUUID } = require('node:crypto')
const { codexWork, commandStream } = require('./work.cjs')
const sandboxes = {
  'read-only': 'read-only',
  workspace: 'workspace-write',
  'full-access': 'danger-full-access',
}
// An Access chosen before the chat starts applies to every turn, as GTK's
// turn_settings in flowmux-daemon/src/chat_runtime/codex.rs. A chat without one
// (resumed, handed off or saved before Access existed) gets the workspace
// sandbox, never the user's config.toml default.
function accessPolicy({ access, plan }, cwd) {
  if (plan || access === 'read-only')
    return { sandboxPolicy: { type: 'readOnly', networkAccess: false }, approvalPolicy: 'never' }
  if (access === 'full-access')
    return { sandboxPolicy: { type: 'dangerFullAccess' }, approvalPolicy: 'never' }
  return {
    sandboxPolicy: {
      type: 'workspaceWrite',
      writableRoots: [cwd],
      networkAccess: false,
      excludeTmpdirEnvVar: true,
      excludeSlashTmp: true,
    },
    approvalPolicy: 'on-request',
  }
}
function approval(method, params, item, plan) {
  if (method === 'item/tool/requestUserInput') return questions('codex', params.questions)
  const choices = []
  let title,
    detail,
    deny = { decision: 'decline' }
  const permissions = method === 'item/permissions/requestApproval'
  const command = method === 'item/commandExecution/requestApproval'
  const file = method === 'item/fileChange/requestApproval'
  if (!permissions && !command && !file) return
  let known = true,
    once
  if (permissions) {
    title = 'Permissions request'
    known = !!params.permissions && typeof params.permissions === 'object'
    deny = { permissions: {}, scope: 'turn' }
  } else if (command) {
    title = 'Allow command'
    known = !!(params.command || item?.command)
  } else {
    title = 'Allow file changes'
    known = !!(item?.changes?.length || params.grantRoot)
  }
  const diff =
    file &&
    Array.isArray(item?.changes) &&
    item.changes.length > 0 &&
    item.changes.every((change) => typeof change?.diff === 'string')
  const context = {
    grantRoot: params.grantRoot,
    permissions: params.permissions,
    network: params.networkApprovalContext,
    additionalPermissions: params.additionalPermissions,
    changes: diff ? undefined : item?.changes,
  }
  detail = [
    params.reason,
    params.cwd || item?.cwd,
    params.command || item?.command,
    Object.values(context).some((v) => v != null) ? JSON.stringify(context, null, 2) : '',
    // Keep path, operation and any extra metadata visible beside each literal patch.
    ...(diff
      ? item.changes.map(({ diff, ...metadata }) => JSON.stringify(metadata) + '\n' + diff)
      : []),
  ]
    .filter(Boolean)
    .join('\n')
    .replace(/[\u0000-\u0009\u000b-\u001f\u007f\u202a-\u202e\u2066-\u2069]/g, (s) =>
      JSON.stringify(s)
        .slice(1, -1)
        .replace(s, '\\u' + s.charCodeAt(0).toString(16).padStart(4, '0')),
    )
  const offers = (name) =>
    params.availableDecisions == null ||
    (Array.isArray(params.availableDecisions) && params.availableDecisions.includes(name))
  if (known && !plan) {
    if (permissions)
      choices.push(['Allow for this turn', { permissions: params.permissions, scope: 'turn' }])
    else if (offers('accept')) {
      const accept = { decision: 'accept' }
      choices.push(['Allow once', accept])
      if (
        params.grantRoot == null &&
        params.permissions == null &&
        params.networkApprovalContext == null &&
        params.additionalPermissions == null &&
        (command
          ? typeof (params.command || item?.command) === 'string'
          : Array.isArray(item?.changes))
      )
        once = accept
      if (offers('acceptForSession'))
        choices.push(['Allow for this session', { decision: 'acceptForSession' }])
    }
  }
  choices.push(['Deny', deny])
  return { title, detail, choices, once, diff }
}
function inputItems(text, files = []) {
  const images = files
    .filter((f) => /\.(png|jpe?g|webp|gif)$/i.test(f))
    .map((path) => ({ type: 'localImage', path }))
  if (text.trim() || !images.length) images.unshift({ type: 'text', text, text_elements: [] })
  return images
}
const { skills, command: slashCommand, goalLine, objective } = require('./codex-commands.cjs')
function codex(child, automatic) {
  let paths = new Map(),
    goal
  const recent = new Set()
  // Threads of subagents. They ask for approval through the parent's turn, or in a turn
  // of their own once that has ended.
  const agents = new Set()
  const agentItems = new Map()
  let thread,
    total,
    current,
    pending,
    interruptId,
    serial = 0
  function send(packet) {
    if (!child.stdin.writable) throw Error('Codex connection closed')
    child.stdin.write(JSON.stringify(packet) + '\n')
  }
  function call(method, params) {
    pending = { id: ++serial, method }
    send({ ...pending, params })
  }
  function dispose() {
    if (!current) return
    clearTimeout(current.timer)
    current.stream.dispose()
    current.queue.clear()
    current.items.clear()
    current = null
    pending = null
    interruptId = null
  }
  function end(error) {
    const finish = current.finish
    dispose()
    finish(error)
  }
  function start(context, emit, finish) {
    if (current || (thread && context.resume !== thread)) throw Error('Unexpected Codex session')
    if (!thread) total = context.resume ? context.settings.usageTotal : { input: 0, output: 0 }
    begin(context, emit, finish)
    if (thread) return context.settings.connectOnly ? end() : submit()
    call('initialize', {
      clientInfo: { name: 'flowmux', title: 'Flowmux', version: require('./package.json').version },
      capabilities: {
        experimentalApi: true,
        // Unused here, and each repeats the whole diff after every edit.
        optOutNotificationMethods: ['turn/diff/updated', 'item/fileChange/patchUpdated', 'item/fileChange/outputDelta'],
      },
    })
  }
  function begin(context, emit, finish) {
    const items = new Map()
    current = {
      before: total,
      context,
      emit,
      finish,
      items,
      stream: commandStream(items, emit),
      early: [],
      queue: promptQueue('codex', emit, (id, result) => send({ id, result }), context.autoAllow),
      timer: setTimeout(() => end('Codex did not start a turn'), 30000),
    }
  }
  function submit() {
    const { settings, input, cwd } = current.context
    if (settings.trackUsage) {
      current.accountRequest = 'usage-' + serial
      send({ id: current.accountRequest, method: 'account/read', params: { refreshToken: false } })
    }
    const action = !settings.files?.length && slashCommand(thread, input)
    if (action) {
      current.action = action[0]
      current.newGoal = Boolean(action[1].objective)
      return call(...action)
    }
    const name = input.startsWith('/') && input.slice(1).split(/\s/u, 1)[0]
    const skill = paths.get(name)
    const prefix = settings.plan
      ? 'Plan only. Investigate the request and present a concrete plan. Do not change files.\n\n'
      : ''
    const items = inputItems(prefix + (skill ? '$' + input.slice(1) : input), settings.files)
    if (skill) items.push({ type: 'skill', name, path: skill })
    call('turn/start', {
      threadId: thread,
      input: items,
      effort: settings.effort || undefined,
      summary: 'auto',
      model: settings.model || undefined,
      // Standard clears a tier an earlier turn chose.
      ...(settings.speed
        ? { serviceTier: settings.speed === 'default' ? null : settings.speed }
        : {}),
      approvalPolicy: 'on-request',
      approvalsReviewer: 'user',
      ...accessPolicy(settings, cwd),
    })
  }
  function steer(text, files, reply) {
    if (!current?.turn || current.action || current.stopping || current.steer || current.completed)
      throw Error('The running turn cannot take another message now.')
    const id = ++serial
    send({
      id,
      method: 'turn/steer',
      params: {
        threadId: thread,
        expectedTurnId: current.turn,
        clientUserMessageId: randomUUID(),
        input: inputItems(text, files),
      },
    })
    current.steer = { id, reply }
  }
  function interrupt() {
    if (!current || current.stopping || current.completed) return
    if (current.approvals) {
      current.queue.decline()
      return end()
    }
    current.stopping = true
    current.queue.clear()
    current.emit({ approval: null, activity: 'Stopping…' })
    clearTimeout(current.timer)
    current.timer = setTimeout(() => end('Codex did not stop in time'), 12000)
    if (current.turn) sendInterrupt()
  }
  function sendInterrupt() {
    interruptId = ++serial
    send({
      method: 'turn/interrupt',
      id: interruptId,
      params: { threadId: current.reviewThread || thread, turnId: current.turn },
    })
  }
  function request({ id, method, params }) {
    const { turn, queue, items, context } = current
    if (
      current.stopping ||
      !turn ||
      (!agents.has(params?.threadId) &&
        (params?.threadId !== (current.reviewThread || thread) || params.turnId !== turn)) ||
      queue.has(id)
    )
      return send({ id, error: { code: -32602, message: 'Unknown turn' } })
    const item = items.get(params.itemId) || agentItems.get(params.itemId)
    const prompt = approval(method, params, item, context.settings.plan)
    if (!prompt) return send({ id, error: { code: -32601, message: 'Unsupported request' } })
    if (!queue.add(id, prompt))
      send({ id, error: { code: -32000, message: 'Too many requests are waiting for approval' } })
  }
  function response({ id, result, error }) {
    if (current.accountRequest && id === current.accountRequest) {
      current.emit({ owner: require('./usage.cjs').owner('codex', result?.account) })
      return
    }
    if (current.steer && id === current.steer.id) {
      const { reply } = current.steer
      current.steer = null
      if (error) reply('rejected', error.message || 'Codex rejected this message.')
      else if (!result || (result.turnId && result.turnId !== current.turn)) reply('unknown')
      else reply('accepted')
      if (current?.completed) finishTurn(current.completed)
      return
    }
    if (interruptId && id === interruptId) {
      if (error) end(error.message || 'Codex interrupt failed')
      return
    }
    if (!pending || id !== pending.id) return
    const { method } = pending
    pending = null
    if (error && method !== 'skills/list') return end(error.message || 'Codex request failed')
    const { cwd, resume, settings } = current.context
    if (method === 'initialize') {
      send({ method: 'initialized', params: {} })
      call('skills/list', { cwds: [cwd] })
    } else if (method === 'skills/list') {
      const list = skills(result?.data)
      paths = list.paths
      current.emit({ commands: list.entries })
      call(resume ? 'thread/resume' : 'thread/start', {
        cwd,
        model: settings.model || undefined,
        threadId: resume || undefined,
        excludeTurns: resume ? true : undefined,
        sandbox: settings.plan ? 'read-only' : sandboxes[settings.access] || 'workspace-write',
        approvalPolicy: 'on-request',
        approvalsReviewer: 'user',
      })
    } else if (method === 'thread/start' || method === 'thread/resume') {
      thread = result?.thread?.id
      if (
        typeof thread !== 'string' ||
        !/^[\w-]{1,128}$/.test(thread) ||
        (resume && thread !== resume)
      )
        return end('Unexpected Codex thread')
      current.emit({ sessionId: thread, model: result.model })
      if (current.context.settings.connectOnly) return end()
      if (current.stopping) return end('Stopped before submitting a turn')
      submit()
    } else if (method.startsWith('thread/goal/')) {
      const clear = method === 'thread/goal/clear'
      if (!clear && result?.goal === undefined) return end('Missing Codex goal')
      goal = clear ? null : result.goal
      current.emit({ text: clear ? 'Goal cleared.' : goalLine(goal, current.newGoal) })
      const early = current.early
      end()
      for (const frame of early) receive(frame)
    } else {
      const turn = result?.turn?.id
      if (method === 'review/start') current.reviewThread = result?.reviewThreadId
      // Compaction may return an empty object and only notify thread/compacted.
      if (typeof turn === 'string' && turn) bind(turn)
      else if (method !== 'thread/compact/start') return end('Missing Codex turn ID')
      const active = current
      for (const frame of active.early.splice(0)) {
        if (active !== current) break
        receive(frame)
      }
    }
  }
  function bind(turn) {
    current.turn = turn
    recent.add(turn)
    if (recent.size > 128) recent.delete(recent.values().next().value)
    if (current.stopping) sendInterrupt()
    else {
      clearTimeout(current.timer)
      if (!current.action) current.emit({ steerReady: true })
    }
  }
  function registerAgents(item) {
    if (item?.type === 'subAgentActivity' && item.kind === 'started') agents.add(item.agentThreadId)
    if (item?.type === 'collabAgentToolCall' && item.tool === 'spawnAgent')
      for (const id of item.receiverThreadIds || []) agents.add(id)
    agents.delete(undefined)
  }
  function receive(event) {
    if (!event || event.params === null) return
    const { method, params: p = {} } = event
    const startId = method === 'turn/started' && p.turn?.id
    const fresh =
      thread &&
      p.threadId === thread &&
      typeof startId === 'string' &&
      startId &&
      !recent.has(startId)
    if (
      thread &&
      p.threadId === thread &&
      event.id == null &&
      (method === 'thread/goal/updated' || method === 'thread/goal/cleared')
    ) {
      goal = method === 'thread/goal/cleared' ? null : p.goal
      current?.emit({ activity: goal ? goalLine(goal) : 'Goal cleared.' })
      return
    }
    if (!current && fresh && goal?.status === 'active' && event.id == null) {
      const next = automatic?.('Codex continues toward the goal: ' + objective(goal))
      if (next) {
        begin(next.context, next.emit, next.finish)
        bind(startId)
      }
    }
    const agent = agents.has(p.threadId)
    if (agent) {
      registerAgents(p.item)
      // Keep what an approval would run or change. The agent's other steps stay out of the chat.
      if (method === 'item/started' && p.item?.id) agentItems.set(p.item.id, p.item)
      else if (method === 'item/completed') agentItems.delete(p.item?.id)
      else if (!current && method && event.id != null) {
        const next = automatic?.('Codex agent needs your answer')
        if (next) {
          begin(next.context, next.emit, next.finish)
          clearTimeout(current.timer)
          current.turn = 'approvals'
          current.approvals = true
        }
      }
    }
    if (!current) {
      if (method && event.id != null)
        send({ id: event.id, error: { code: -32602, message: 'No active turn' } })
      return
    }
    if (!method) return response(event)
    if (current.completed) return
    if (method === 'account/rateLimits/updated' && event.id == null) {
      current.emit({ limit: require('./chat-limit.cjs').codexLimit(p.rateLimits) })
      return
    }
    // Wait for the authoritative ID before routing early review or chat requests.
    if (
      !current.turn &&
      pending &&
      (pending.method === 'turn/start' || current.action) &&
      (p.threadId === thread || pending.method === 'review/start')
    ) {
      if (current.early.length >= 256) return end('Too many events before Codex turn ID')
      current.early.push(event)
      return
    }
    if (event.id != null) {
      request(event)
      return settleApprovals()
    }
    if (current.action === 'thread/compact/start' && p.threadId === thread && !current.turn) {
      if (fresh) bind(startId)
      else if (method === 'thread/compacted' && !recent.has(p.turnId)) return compacted()
      else if (method === 'turn/completed' && p.turn?.id && !recent.has(p.turn.id)) bind(p.turn.id)
    }
    const { turn, queue, items, emit } = current
    if (agent) {
      if (method === 'serverRequest/resolved') queue.remove(p.requestId)
      return settleApprovals()
    }
    if (p.threadId === thread) registerAgents(p.item)
    if (
      !turn ||
      p.threadId !== (current.reviewThread || thread) ||
      (p.turnId && p.turnId !== turn) ||
      (p.turn?.id && p.turn.id !== turn)
    )
      return
    if (current.stopping && method !== 'turn/completed') return
    // A retry is still the same live turn. Only turn/completed releases the queue.
    if (method === 'error' && p.turnId === turn && p.willRetry === true) {
      const info = p.error?.codexErrorInfo
      const retry =
        info?.responseStreamDisconnected || info?.responseStreamConnectionFailed || info?.httpConnectionFailed
          ? 'reconnecting'
          : 'retrying'
      if (current.retry !== retry) emit({ retry })
      current.retry = retry
      return
    }
    if (current.retry && p.turnId === turn && (/^item\//.test(method) || method === 'turn/plan/updated')) {
      current.retry = null
      emit({ retry: null })
    }
    const item = p.item
    switch (method) {
      case 'item/started': {
        const work = codexWork(item, true)
        if (work) {
          items.set(item.id, item)
          emit({ work })
        }
        break
      }
      case 'item/reasoning/summaryTextDelta':
        current.stream.summary(p.itemId, p.delta, p.summaryIndex)
        break
      case 'turn/plan/updated':
        if (Array.isArray(p.plan))
          emit({
            work: {
              id: 'plan',
              kind: 'plan',
              title: 'Plan',
              running: false,
              detail: p.plan
                .map((step) => (step?.status === 'completed' ? '✓ ' : step?.status === 'inProgress' ? '→ ' : '· ') + (step?.step || ''))
                .join('\n').slice(0, 16384),
            },
          })
        break
      case 'item/commandExecution/outputDelta':
        current.stream.append(p.itemId, p.delta)
        break
      case 'item/agentMessage/delta':
      case 'item/plan/delta':
        if (p.delta) emit({ delta: p.delta })
        break
      case 'item/completed':
        if (item?.type === 'imageView' || item?.type === 'imageGeneration') {
          if (item.success !== false && !['failed', 'declined', 'cancelled', 'canceled'].includes(item.status))
            emit({ image: { path: item.path || item.savedPath, alt: item.revisedPrompt } })
          break
        }
        if (
          item?.type === 'commandExecution' &&
          item.status === 'completed' &&
          (item.exitCode == null || item.exitCode === 0) &&
          createsPull(item.command || items.get(item.id)?.command)
        ) {
          const pulls = createdPulls(item.aggregatedOutput)
          if (pulls.length) emit({ pulls })
        }
        if (item?.id) {
          const work = current.stream.finish(item)
          if (work) emit({ work })
          if (item.type === 'mcpToolCall' && work && !work.failed && Array.isArray(item.result?.content))
            for (const part of item.result.content)
              if (part?.type === 'image')
                emit({ image: { data: part.data, mimeType: part.mimeType, alt: item.tool } })
          items.delete(item.id)
        }
        if (item?.type === 'exitedReviewMode' && item.review) emit({ text: item.review })
        if (['agentMessage', 'plan'].includes(item?.type) && item.text) emit({ text: item.text })
        break
      case 'thread/tokenUsage/updated': {
        const { last, total: reported, modelContextWindow: window } = p.tokenUsage || {}
        const count = (n) => Number.isSafeInteger(n) && n >= 0
        const used = last?.totalTokens
        if (count(used) && count(window) && window > 0) emit({ context: { used, window } })
        // Thread totals can be repeated for each model call. Emit a single
        // difference at completion, excluding prior activity on cold resume.
        if (count(reported?.inputTokens) && count(reported.outputTokens)) {
          total = current.reported = { input: reported.inputTokens, output: reported.outputTokens }
          // Without a saved baseline, only the last model call can be
          // attributed to this turn. Do not count the whole resumed thread.
          if (
            !current.before &&
            count(last?.inputTokens) &&
            count(last.outputTokens) &&
            last.inputTokens <= total.input &&
            last.outputTokens <= total.output
          ) {
            current.before = {
              input: total.input - last.inputTokens,
              output: total.output - last.outputTokens,
            }
          }
          const from = current.before
          current.usage =
            from &&
            count(from.input) &&
            count(from.output) &&
            total.input >= from.input &&
            total.output >= from.output
              ? {
                  input_tokens: total.input - from.input,
                  output_tokens: total.output - from.output,
                }
              : undefined
        } else if (!current.usage && count(last?.inputTokens) && count(last.outputTokens)) {
          current.usage = { input_tokens: last.inputTokens, output_tokens: last.outputTokens }
        }
        break
      }
      case 'serverRequest/resolved':
        queue.remove(p.requestId)
        break
      case 'thread/compacted':
        if (current.action === 'thread/compact/start') return compacted()
        emit({ activity: 'Conversation compacted.' })
        break
      case 'turn/completed':
        if (p.turn?.id !== turn) break
        // The RPC result can arrive after completion. Keep ownership of the
        // turn until we know whether Codex accepted the extra input.
        if (current.steer) {
          current.completed = p.turn
          clearTimeout(current.timer)
          current.timer = setTimeout(
            () => end('Codex did not confirm the additional message'),
            12000,
          )
          current.emit({ steerReady: false, approval: null })
          return
        }
        finishTurn(p.turn)
        break
    }
  }
  // A turn that only holds the requests of an agent ends with the last answer.
  function settleApprovals() {
    if (current?.approvals && !current.queue.size) end()
  }
  function compacted() {
    if (!current.stopping) current.emit({ text: 'Conversation compacted.' })
    end()
  }
  function finishTurn(turn) {
    if (current.stopping && ['interrupted', 'completed'].includes(turn.status)) return end()
    if (turn.status === 'completed') {
      if (current.action === 'thread/compact/start') return compacted()
      if (current.usage || current.reported)
        current.emit({ usage: current.usage, usageTotal: current.reported })
      if (!current.reviewThread || current.reviewThread === thread)
        current.emit({ checkpoint: turn.id })
    }
    end(turn.status === 'completed' ? null : turn.error?.message || 'Turn failed')
  }
  return {
    start,
    steer,
    receive,
    dispose,
    interrupt,
    refreshPermissions() {
      if (!current || current.stopping) return
      current.queue.refreshPermissions()
      settleApprovals()
    },
    answer(key, label, answers) {
      if (!current || current.stopping) throw Error('No pending request')
      current.queue.answer(key, label, answers)
      settleApprovals()
    },
  }
}
module.exports = { codex, approval, accessPolicy }
