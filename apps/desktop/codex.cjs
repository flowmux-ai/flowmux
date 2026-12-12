// SPDX-License-Identifier: GPL-3.0-or-later
// One app-server per submitted turn. Keep RPC ids and the exact replies in
// the main process. Renderers can answer only the current prompt for their tab.
const { randomUUID } = require('node:crypto')
const maxDetail = 32768
function approval(method, params, item, plan) {
  const choices = []
  let title,
    detail,
    deny = { decision: 'decline' }
  const permissions = method === 'item/permissions/requestApproval'
  const command = method === 'item/commandExecution/requestApproval'
  const file = method === 'item/fileChange/requestApproval'
  if (!permissions && !command && !file) return
  let known = true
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
  const context = {
    grantRoot: params.grantRoot,
    permissions: params.permissions,
    network: params.networkApprovalContext,
    additionalPermissions: params.additionalPermissions,
    changes: item?.changes,
  }
  detail = [
    params.reason,
    params.cwd || item?.cwd,
    params.command || item?.command,
    Object.values(context).some((v) => v != null) ? JSON.stringify(context, null, 2) : '',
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
  if (known && !plan && detail.length <= maxDetail) {
    if (permissions)
      choices.push(['Allow for this turn', { permissions: params.permissions, scope: 'turn' }])
    else if (offers('accept')) {
      choices.push(['Allow once', { decision: 'accept' }])
      if (offers('acceptForSession'))
        choices.push(['Allow for this session', { decision: 'acceptForSession' }])
    }
  }
  if (detail.length > maxDetail) detail = detail.slice(0, maxDetail) + '\n…'
  choices.push(['Deny', deny])
  return { title, detail, choices }
}
function codex(child, { cwd, resume, settings, input }, emit, finish) {
  let thread,
    turn,
    done = false,
    next = 1
  const queue = [],
    items = new Map()
  const send = (packet) => {
    if (!done && child.stdin.writable) child.stdin.write(JSON.stringify(packet) + '\n')
  }
  const call = (method, params) => send({ method, params, id: next++ })
  const show = () => emit({ approval: queue[0]?.view || null, name: 'codex' })
  const timer = setTimeout(() => end('Codex did not start a turn'), 30000)
  function end(error) {
    if (done) return
    done = true
    clearTimeout(timer)
    finish(error)
  }
  function request({ id, method, params }) {
    if (
      !thread ||
      !turn ||
      params.threadId !== thread ||
      params.turnId !== turn ||
      queue.some((q) => q.id === id)
    )
      return send({ id, error: { code: -32602, message: 'Unknown turn' } })
    const prompt = approval(method, params, items.get(params.itemId), settings.plan)
    if (!prompt) return send({ id, error: { code: -32601, message: 'Unsupported request' } })
    if (queue.length >= 16) return end('Too many simultaneous approval requests')
    const { title, detail, choices } = prompt
    queue.push({
      id,
      choices,
      view: { key: randomUUID(), title, detail, labels: choices.map((c) => c[0]) },
    })
    if (queue.length === 1) show()
  }
  function response({ id, result, error }) {
    if (id !== next - 1) return
    if (error) return end(error.message || 'Codex request failed')
    if (id === 1) {
      send({ method: 'initialized', params: {} })
      call(resume ? 'thread/resume' : 'thread/start', {
        cwd,
        model: settings.model || undefined,
        threadId: resume || undefined,
        excludeTurns: resume ? true : undefined,
        sandbox: settings.plan ? 'read-only' : undefined,
        approvalPolicy: 'on-request',
        approvalsReviewer: 'user',
      })
    } else if (id === 2) {
      thread = result?.thread?.id
      if (!/^[\w-]{1,128}$/.test(thread || '') || (resume && thread !== resume))
        return end('Unexpected Codex thread')
      emit({ sessionId: thread, model: result.model })
      const images = (settings.files || [])
        .filter((f) => /\.(png|jpe?g|webp|gif)$/i.test(f))
        .map((path) => ({ type: 'localImage', path }))
      call('turn/start', {
        threadId: thread,
        input: [{ type: 'text', text: input, text_elements: [] }, ...images],
        effort: settings.effort || undefined,
        model: settings.model || undefined,
        approvalPolicy: 'on-request',
        approvalsReviewer: 'user',
      })
    } else if (id === 3) {
      clearTimeout(timer)
      turn = result?.turn?.id
    }
  }
  function receive(event) {
    if (done || !event || event.params === null) return
    const { method, params: p = {} } = event
    if (!method) return response(event)
    if (event.id != null) return request(event)
    if (!thread || p.threadId !== thread || (turn && p.turnId && p.turnId !== turn)) return
    const item = p.item
    switch (method) {
      case 'turn/started':
        turn = p.turn?.id
        break
      case 'item/started':
        if (item?.id) items.set(item.id, item)
        if (
          item?.type === 'commandExecution' ||
          item?.type === 'mcpToolCall' ||
          item?.type === 'fileChange'
        )
          emit({ activity: String(item.command || item.tool || 'Editing files').slice(0, 400) })
        break
      case 'item/agentMessage/delta':
      case 'item/plan/delta':
        if (p.delta) emit({ delta: p.delta })
        break
      case 'item/completed':
        if (item?.id) items.delete(item.id)
        if (['agentMessage', 'plan'].includes(item?.type) && item.text) emit({ text: item.text })
        break
      case 'thread/tokenUsage/updated': {
        const last = p.tokenUsage?.last
        if (last)
          emit({ usage: { input_tokens: last.inputTokens, output_tokens: last.outputTokens } })
        break
      }
      case 'serverRequest/resolved': {
        const i = queue.findIndex((q) => q.id === p.requestId)
        if (i !== -1) {
          queue.splice(i, 1)
          if (!i) show()
        }
        break
      }
      case 'turn/completed':
        if (turn && p.turn?.id !== turn) break
        end(p.turn?.status === 'completed' ? null : p.turn?.error?.message || 'Turn failed')
        break
    }
  }
  call('initialize', {
    clientInfo: { name: 'flowmux', title: 'Flowmux', version: require('./package.json').version },
    capabilities: { experimentalApi: true },
  })
  return {
    receive,
    dispose() {
      done = true
      clearTimeout(timer)
      queue.length = 0
      items.clear()
    },
    answer(key, label) {
      const head = queue[0]
      const choice = head?.choices.find(([name]) => name === label)
      if (done || !choice || head.view.key !== key)
        throw Error('This approval is no longer available')
      queue.shift()
      send({ id: head.id, result: choice[1] })
      show()
    },
  }
}
module.exports = { codex, approval }
