// SPDX-License-Identifier: GPL-3.0-or-later
// Agent Client Protocol chats (Gemini CLI, Antigravity, OpenCode), one agent
// process per conversation as in GTK. Request IDs, permission options and
// replies stay in the main process.
const fs = require('node:fs')
const { execFile } = require('node:child_process')
const { promptQueue } = require('./prompts.cjs')
const maxDetail = 32768
const names = { gemini: 'Gemini', opencode: 'OpenCode', agy: 'Antigravity' }
const programs = { gemini: 'gemini', opencode: 'opencode', agy: 'agy' }
// ACP carries the identifier in JSON. CLI providers also use it as an argument.
function validSession(provider, id, clineAcp = false) {
  if (typeof id !== 'string' || Object.hasOwn(Object.prototype, id)) return false
  return Object.hasOwn(names, provider) || (provider === 'cline' && clineAcp)
    ? /^[\w.:-]{1,128}$/.test(id)
    : /^\w[\w-]{0,127}$/.test(id)
}
const clip = (s, n = maxDetail) => (s.length > n ? s.slice(0, n) + '\n…' : s)
const str = (v) => (typeof v === 'string' ? v : '')
// GTK's check for modes that skip permission prompts.
const elevated = (choice) =>
  [choice?.id, choice?.name].some((v) =>
    ['fullaccess', 'bypasspermissions', 'yolo', 'approveall', 'allowall', 'unrestricted'].includes(
      str(v).toLowerCase().replace(/[-_ ]/g, ''),
    ),
  )
// Older Gemini CLI releases name the flag --experimental-acp.
let geminiFlag
function acpArguments(provider, env = process.env) {
  if (provider !== 'gemini') return Promise.resolve(['acp'])
  // On Windows `gemini` is an npm .cmd shim, which only cmd.exe can run, as in chat.cjs.
  const bin = require('./chat.cjs').program(programs.gemini, undefined, env)
  geminiFlag ??= new Promise((resolve) =>
    execFile(
      bin.shell ? `"${bin.file}"` : bin.file,
      ['--help'],
      {
        env: { ...env, NO_BROWSER: 'true' },
        timeout: 5000,
        windowsHide: true,
        ...(bin.shell ? { shell: true } : {}),
      },
      (error, stdout = '', stderr = '') => {
        const words = (stdout + ' ' + stderr).split(/\s+/).map((w) => w.replace(/,$/, ''))
        resolve(words.includes('--acp') || error ? '--acp' : '--experimental-acp')
      },
    ),
  )
  return geminiFlag.then((flag) => [flag])
}
function work(update, previous) {
  const kind = str(update.kind)
  const row = previous || {
    id: str(update.toolCallId),
    kind: 'tool call',
    title: 'Tool',
    detail: '',
    running: true,
  }
  if (['read', 'search', 'fetch'].includes(kind)) row.kind = 'read'
  else if (['edit', 'delete', 'move'].includes(kind)) row.kind = 'file change'
  else if (kind === 'execute') row.kind = 'command'
  if (str(update.title)) row.title = clip(update.title, 200)
  if (update.status === 'failed') Object.assign(row, { running: false, failed: true })
  else if (update.status === 'completed') row.running = false
  const parts = []
  if (update.rawInput != null) parts.push(JSON.stringify(update.rawInput, null, 2))
  for (const c of Array.isArray(update.content) ? update.content.slice(0, 100) : []) {
    if (c?.type === 'content') parts.push(str(c.content?.text))
    else if (c?.type === 'diff' && str(c.path))
      parts.push(
        c.path +
          '\n' +
          (c.oldText == null ? '' : str(c.oldText).replace(/^/gm, '-') + '\n') +
          str(c.newText).replace(/^/gm, '+'),
      )
  }
  const detail = parts.filter(Boolean).join('\n')
  if (detail) {
    if (!row.detail || detail.startsWith(row.detail)) row.detail = clip(detail)
    else if (!row.detail.endsWith(detail)) row.detail = clip(row.detail + '\n' + detail)
  }
  return row
}
function acp(child, provider) {
  const name = provider === 'cline' ? 'Cline' : names[provider]
  let serial = 0,
    key,
    images = false,
    options = [],
    // Older agents report models and modes outside configOptions.
    legacy = {},
    current
  const waits = new Map()
  function send(packet) {
    if (!child.stdin.writable) throw Error(name + ' connection closed')
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...packet }) + '\n')
  }
  function rpc(method, params) {
    const id = ++serial
    send({ id, method, params })
    return new Promise((resolve, reject) => waits.set(id, { resolve, reject }))
  }
  function end(error) {
    if (!current) return
    const { finish, timer, queue, permissions } = current
    clearTimeout(timer)
    for (const id of permissions) send({ id, result: { outcome: { outcome: 'cancelled' } } })
    queue.clear()
    current = null
    finish(error)
  }
  function flush() {
    if (current.partial) current.emit({ text: current.partial })
    current.partial = ''
  }
  // Apply a choice through the agent's own option, as GTK does. A value that
  // is already current is left alone.
  async function choose(categories, method, field, value) {
    if (!value) return
    const option = options.find((o) => categories.includes(o?.category))
    if (option?.currentValue === value) return
    if (option) {
      const result = await rpc('session/set_config_option', {
        sessionId: key,
        configId: option.id,
        value,
      })
      if (Array.isArray(result?.configOptions)) options = result.configOptions
      if (options.find((o) => o?.id === option.id)?.currentValue !== value)
        throw Error('The agent did not apply ' + option.id)
    } else if (method) {
      const [data, currentField] =
        field === 'modelId' ? [legacy.models, 'currentModelId'] : [legacy.modes, 'currentModeId']
      // Without the agent's own menu there is nothing to change.
      if (!data || data[currentField] === value) return
      await rpc(method, { sessionId: key, [field]: value })
      data[currentField] = value
    }
  }
  async function run(context) {
    const { cwd, resume, settings, input } = context
    if (settings.plan) throw Error('This agent does not support read-only Plan.')
    if (!key) {
      const init = await rpc('initialize', {
        protocolVersion: 1,
        clientCapabilities: {},
        clientInfo: {
          name: 'flowmux',
          title: 'Flowmux',
          version: require('./package.json').version,
        },
      })
      if (init?.protocolVersion !== 1)
        throw Error('This agent requires an unsupported ACP protocol version.')
      images = init.agentCapabilities?.promptCapabilities?.image === true
      let result
      if (resume) {
        if (init.agentCapabilities?.loadSession !== true)
          throw Error(
            'This agent cannot resume a saved chat. The conversation remains available here.',
          )
        // The agent replays the saved conversation; it is already shown here.
        current.loading = true
        result = await rpc('session/load', { sessionId: resume, cwd, mcpServers: [] })
        current.loading = false
        key = resume
      } else {
        result = await rpc('session/new', { cwd, mcpServers: [] })
        key = result?.sessionId
        if (!validSession(provider, key, true))
          throw Error('Missing ACP session ID')
      }
      if (Array.isArray(result?.configOptions)) options = result.configOptions
      legacy = { models: result?.models, modes: result?.modes }
    } else if (resume !== key) throw Error('Unexpected ' + name + ' session')
    current.emit({ sessionId: key })
    await choose(['model'], 'session/set_model', 'modelId', settings.model)
    await choose(['thought_level', 'model_config'], null, null, settings.effort)
    // Antigravity's Full Access is its launch flag, not a mode (see chat.cjs).
    if (!(provider === 'agy' && settings.access === 'full-access'))
      await choose(['mode'], 'session/set_mode', 'modeId', settings.access)
    const mode = options.find((o) => o?.category === 'mode')
    const modes = mode
      ? (mode.options || [])
          .flatMap((o) => o?.options || [o])
          .map((o) => ({ id: o?.value, name: o?.name }))
      : (legacy.modes?.availableModes || []).map((o) => ({ id: o?.id, name: o?.name }))
    const active = mode ? mode.currentValue : legacy.modes?.currentModeId
    // A mode the user confirmed in Add Chat may skip prompts; any other may not.
    if (active !== settings.access && elevated(modes.find((m) => m.id === active)))
      throw Error(
        name + ' is set to skip permission prompts. Choose a less permissive mode for this chat.',
      )
    if (settings.connectOnly) return end()
    const prompt = []
    if (input.trim() || !settings.files?.length) prompt.push({ type: 'text', text: input })
    if (settings.files?.length && !images) throw Error(name + ' does not accept images.')
    for (const file of settings.files || [])
      prompt.push({
        type: 'image',
        mimeType: 'image/png',
        data: fs.readFileSync(file).toString('base64'),
      })
    // A stop before the prompt was sent has nothing to cancel.
    if (current.stopping) return end()
    clearTimeout(current.timer)
    const result = await rpc('session/prompt', { sessionId: key, prompt })
    if (!current) return
    flush()
    const reason = result?.stopReason
    if (reason === 'refusal') return end('The agent declined to continue.')
    // A usage_update describes the context window. The prompt reply reports per-turn tokens.
    const { inputTokens, outputTokens } = result?.usage || {}
    if (
      !current.stopping &&
      [inputTokens, outputTokens].every((n) => Number.isSafeInteger(n) && n >= 0)
    )
      current.emit({ usage: { input_tokens: inputTokens, output_tokens: outputTokens } })
    if (reason === 'max_tokens') current.emit({ activity: 'The agent reached its output limit.' })
    if (reason === 'max_turn_requests')
      current.emit({ activity: 'The agent reached its request limit.' })
    end()
  }
  function start(context, emit, finish) {
    if (current) throw Error('Unexpected ' + name + ' turn')
    current = {
      context,
      emit,
      finish,
      partial: '',
      work: new Map(),
      permissions: new Set(),
      queue: null,
      timer: setTimeout(() => end(name + ' did not respond'), 60000),
    }
    const turn = current
    current.queue = promptQueue(
      provider,
      emit,
      (id, result) => {
        turn.permissions.delete(id)
        send({ id, result })
      },
      context.autoAllow,
    )
    run(context).catch((e) => {
      if (current === turn) end(e.message)
    })
  }
  function permission(id, params) {
    const call = params?.toolCall || {}
    const row = current.work.get(str(call.toolCallId))
    const input =
      call.rawInput == null ? row?.detail || '' : JSON.stringify(call.rawInput, null, 2)
    // Name the tool even when its input is unknown and it cannot be allowed.
    const detail = [str(call.title) || row?.title, input].filter(Boolean).join('\n')
    const choices = []
    let once
    for (const option of Array.isArray(params?.options) ? params.options : []) {
      const reply = { outcome: { outcome: 'selected', optionId: option?.optionId } }
      if (typeof option?.optionId !== 'string') continue
      if (['reject_once', 'reject_always'].includes(option.kind))
        choices.push([str(option.name) || 'Deny', reply])
      else if (option.kind === 'allow_once' && input) {
        choices.push([str(option.name) || 'Allow once', reply])
        once = reply
      }
    }
    if (!choices.length) return send({ id, result: { outcome: { outcome: 'cancelled' } } })
    current.permissions.add(id)
    if (!current.queue.add(id, { title: 'Agent permission request', detail, choices, once })) {
      current.permissions.delete(id)
      send({ id, result: { outcome: { outcome: 'cancelled' } } })
    }
  }
  // The agent's own mode and option changes, as GTK's frame. Keep them for
  // choose() and the permission check, and report the menus they change.
  function track(u) {
    if (u?.sessionUpdate === 'config_option_update' && Array.isArray(u.configOptions))
      options = u.configOptions
    else if (u?.sessionUpdate === 'current_mode_update' && str(u.currentModeId)) {
      const mode = options.find((o) => o?.category === 'mode')
      if (mode) mode.currentValue = u.currentModeId
      if (legacy.modes) legacy.modes.currentModeId = u.currentModeId
    } else return
    const catalog = require('./chat-catalog.cjs').acpCatalog(
      { configOptions: options, ...legacy },
      provider,
    )
    if (provider === 'cline') catalog.clineAcp = images
    // Antigravity's Full Access is its launch flag, which a mode change keeps.
    if (provider === 'agy' && current?.context.settings.access === 'full-access')
      catalog.access.current = 'full-access'
    return catalog
  }
  function update(u) {
    const { emit } = current
    switch (u?.sessionUpdate) {
      case 'agent_thought_chunk':
        emit({ activity: 'Reasoning…' })
        break
      case 'agent_message_chunk':
        if (u.content?.type === 'image') {
          flush()
          emit({ image: { data: u.content.data, mimeType: u.content.mimeType } })
        }
        if (u.content?.type === 'text' && str(u.content.text)) {
          current.partial += u.content.text
          emit({ delta: u.content.text })
        }
        break
      case 'tool_call':
      case 'tool_call_update': {
        const id = str(u.toolCallId)
        if (!id || id.length > 128) break
        if (!current.work.has(id)) flush()
        const row = work(u, current.work.get(id))
        current.work.set(id, row)
        emit({ work: { ...row } })
        if (!row.running && !row.failed && Array.isArray(u.content))
          for (const part of u.content)
            if (part?.type === 'content' && part.content?.type === 'image') {
              flush()
              emit({ image: { data: part.content.data, mimeType: part.content.mimeType, alt: row.title } })
            }
        break
      }
      case 'plan':
        flush()
        emit({
          work: {
            id: 'plan',
            kind: 'plan',
            title: 'Plan',
            running: false,
            detail: (Array.isArray(u.entries) ? u.entries : [])
              .map((e) => (e?.status === 'completed' ? '✓ ' : e?.status === 'in_progress' ? '→ ' : '· ') + str(e?.content))
              .join('\n'),
          },
        })
        break
      // The agent's own commands join the / menu, as GTK's update_commands.
      case 'available_commands_update':
        if (Array.isArray(u.availableCommands))
          emit({
            commands: require('./chat-commands.cjs').catalog(
              u.availableCommands.map((c) => ({
                name: c?.name,
                description: str(c?.description).split('\n')[0],
                argumentHint: str(c?.input?.hint),
                builtin: true,
              })),
            ),
          })
        break
      case 'usage_update':
        if (Number.isSafeInteger(u.used) && Number.isSafeInteger(u.size) && u.size > 0)
          emit({ context: { used: u.used, window: u.size } })
        break
    }
  }
  function receive(frame) {
    if (!frame) return
    const { id, method, params } = frame
    if (!method) {
      const wait = waits.get(id)
      if (!wait) return
      waits.delete(id)
      if (frame.error) wait.reject(Error(str(frame.error.message) || name + ' request failed'))
      else wait.resolve(frame.result)
      return
    }
    const ours = !params?.sessionId || params.sessionId === key
    if (
      method === 'session/request_permission' &&
      id != null &&
      current &&
      ours &&
      !current.stopping
    )
      return permission(id, params)
    if (id != null) return send({ id, error: { code: -32601, message: 'Unsupported request' } })
    if (method !== 'session/update' || !ours) return
    const catalog = track(params.update)
    if (current && !current.loading && !current.stopping)
      catalog ? current.emit({ catalog }) : update(params.update)
  }
  return {
    start,
    receive,
    dispose() {
      for (const { reject } of waits.values()) reject(Error(name + ' connection closed'))
      waits.clear()
      if (current) clearTimeout(current.timer)
      current = null
    },
    interrupt() {
      if (!current || current.stopping) return
      current.stopping = true
      for (const id of current.permissions)
        send({ id, result: { outcome: { outcome: 'cancelled' } } })
      current.permissions.clear()
      current.queue.clear()
      current.emit({ approval: null, activity: 'Stopping…' })
      clearTimeout(current.timer)
      current.timer = setTimeout(() => end(name + ' did not stop in time'), 12000)
      if (key) send({ method: 'session/cancel', params: { sessionId: key } })
    },
    steer() {
      throw Error('The running turn cannot take another message now.')
    },
    refreshPermissions() {
      if (current && !current.stopping) current.queue.refreshPermissions()
    },
    answer(key, label, answers) {
      if (!current || current.stopping) throw Error('No pending request')
      current.queue.answer(key, label, answers)
    },
  }
}
module.exports = { acp, acpArguments, names, programs, elevated, validSession }
