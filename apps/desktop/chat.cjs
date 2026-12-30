// SPDX-License-Identifier: GPL-3.0-or-later
// Only an explicit submission starts a provider; Cline requires a literal argv prompt.
const { spawn, execFile } = require('node:child_process')
const fs = require('node:fs')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { compatible, maxPromptLength } = require('./steer.cjs')
const { appendReceipt, savedReceipt } = require('./receipts.cjs')
const { createInterface } = require('node:readline')
const acpChat = require('./acp.cjs')
const clineChat = require('./cline.cjs')
const maxLine = 256 * 1024 * 1024
// Agents that keep one process for the whole conversation.
const persistent = (provider) => provider === 'codex' || Object.hasOwn(acpChat.names, provider)
const providers = ['codex', 'claude', 'cline', ...Object.keys(acpChat.names)]
function claudeUsage(data, cost) {
  const count = (k) => (Number.isSafeInteger(data?.[k]) && data[k] >= 0 ? data[k] : 0)
  const input_tokens =
    count('input_tokens') + count('cache_creation_input_tokens') + count('cache_read_input_tokens')
  const output_tokens = count('output_tokens')
  if (input_tokens + output_tokens)
    return { input_tokens, output_tokens, ...(Number.isFinite(cost) && cost >= 0 ? { cost } : {}) }
}
function parse(provider, event) {
  if (provider !== 'claude') return null
  if (event.type === 'system' && event.subtype === 'init') {
    return { sessionId: event.session_id, model: event.model }
  } else if (event.type === 'stream_event') {
    const e = event.event
    if (!event.parent_tool_use_id && ['message_start', 'message_delta'].includes(e?.type)) {
      const usage = claudeUsage(e.type === 'message_start' ? e.message?.usage : e.usage)
      if (usage) return { used: usage.input_tokens + usage.output_tokens }
    }
    if (event.parent_tool_use_id) return null
    if (e?.delta?.type === 'text_delta') return { delta: e.delta.text }
    if (e?.content_block?.type === 'thinking') return { activity: 'Reasoning…' }
    if (e?.content_block?.type === 'tool_use') return { activity: e.content_block.name }
  } else if (event.type === 'result') {
    return {
      sessionId: event.session_id,
      usage: claudeUsage(event.usage, event.total_cost_usd),
      // A result UUID identifies a charge, not a rewindable assistant message.
      ...(typeof event.uuid === 'string' && require('./fork.cjs').uuid.test(event.uuid)
        ? { usageId: event.uuid }
        : {}),
      ...(event.is_error ? { error: event.result } : { text: event.result }),
    }
  }
  return null
}
// The Access choices GTK offers before a chat starts (chat_runtime codex.rs, claude.rs).
const accessModes = {
  codex: ['read-only', 'workspace', 'full-access'],
  claude: ['default', 'plan', 'acceptEdits', 'bypassPermissions'],
}
function checkAccess(provider, access) {
  // ACP agents name their own modes, read from session/new as in GTK.
  const valid = Object.hasOwn(acpChat.names, provider)
    ? /^[\w.:-]{1,64}$/.test(access)
    : accessModes[provider]?.includes(access)
  if (access && !valid) throw Error('Invalid access')
  return access || ''
}
function argumentsFor(
  provider,
  resume,
  { model, effort, speed, plan, access, forkFrom, forkAt, acpArgs, clineAcp, orchestrator } = {},
) {
  if (resume && !acpChat.validSession(provider, resume, clineAcp)) throw Error('Invalid session')
  if (provider === 'cline') {
    if (resume && !clineAcp && !clineChat.validSession(resume)) throw Error('Invalid Cline session')
    if (model || effort || speed || plan || access || forkFrom || forkAt)
      throw Error(
        'Cline chat uses the CLI settings; model, access, plan and forks are unavailable.',
      )
    if (clineAcp) return ['--acp']
    // Upstream Cline enables unattended tool execution for positional prompts.
    return ['--json', '--auto-approve', 'false', ...(resume ? ['--id', resume] : [])]
  }
  // ACP modes are agent-defined. A textual instruction cannot enforce Plan's
  // read-only guarantee, including for old queued or restored turns.
  if (plan && Object.hasOwn(acpChat.names, provider))
    throw Error('This agent does not support read-only Plan. Turn off Plan and review Access.')
  // A Codex service tier, sent with each turn.
  if (speed != null && (provider !== 'codex' || !/^[\w-]{1,32}$/.test(speed)))
    throw Error('Invalid speed')
  const flags = []
  const mode = plan ? 'plan' : checkAccess(provider, access)
  // Without a mode Claude would follow the user's own default, which can ask for less than
  // the Ask shown in the chat.
  if (provider === 'claude') flags.push('--permission-mode', mode || 'default')
  if (mode === 'bypassPermissions') flags.push('--allow-dangerously-skip-permissions')
  if (forkFrom) {
    const { uuid } = require('./fork.cjs')
    if (provider !== 'claude' || !uuid.test(forkFrom) || !uuid.test(resume) || resume === forkFrom)
      throw Error('Invalid fork')
    flags.push('--resume', forkFrom, '--fork-session', '--session-id', resume)
    if (forkAt) {
      if (!uuid.test(forkAt)) throw Error('Invalid Claude checkpoint')
      flags.push('--resume-session-at', forkAt)
    }
  }
  if (model) {
    // Catalog ids can carry a context suffix, such as Claude's opus[1m].
    if (!/^[a-zA-Z0-9][\w./:[\]-]{0,99}$/.test(model)) throw Error('Invalid model name')
    flags.push('--model', model)
  }
  if (effort) {
    // Agents report their own levels, such as Codex's minimal or Claude's max.
    if (!/^[a-z]{1,16}$/.test(effort)) throw Error('Invalid effort')
    flags.push('--effort', effort)
  }
  if (provider === 'claude')
    return [
      '-p',
      '--input-format',
      'stream-json',
      '--permission-prompt-tool',
      'stdio',
      '--output-format',
      'stream-json',
      '--verbose',
      '--include-partial-messages',
      '--replay-user-messages',
      ...flags,
      ...(resume && !forkFrom ? ['--resume', resume] : []),
    ]
  if (!Object.hasOwn(acpChat.names, provider)) return ['app-server']
  // GTK starts Antigravity's Full Access with its own flag; it has no such mode.
  const args = acpArgs || ['acp']
  if (provider !== 'agy') return args
  const prefix = []
  if (orchestrator) {
    const { planner, executor } = orchestrator
    if (
      ![planner, executor].every(
        (v) => typeof v === 'string' && /^[a-zA-Z0-9 ._-]{1,100}\([a-zA-Z0-9 _-]{1,24}\)$/.test(v),
      )
    )
      throw Error('Invalid Antigravity role')
    prefix.push('--settings', JSON.stringify({ orchestrator: { planner, executor } }))
  }
  return [...prefix, ...args, ...(mode === 'full-access' ? ['--dangerously-skip-permissions'] : [])]
}
// A chat acts for its own tab, never for the terminal that started the desktop,
// as the native launcher in flowmux-daemon/src/chat_runtime.rs does.
const inherited = [
  'CLAUDECODE',
  'CODEX_THREAD_ID',
  'CODEX_SESSION_ID',
  'FLOWMUX_PANE_ID',
  'FLOWMUX_SURFACE_ID',
  'FLOWMUX_WORKSPACE_ID',
  'FLOWMUX_TAB_ID',
  'FLOWMUX_SOCKET_PATH',
  'FLOWMUX_CHAT_ID',
  'FLOWMUX_CHAT_INSTANCE',
  'FLOWMUX_HOSTED_SHELL',
  'FLOWMUX_CLI_TOKEN',
  'FLOWMUX_DESKTOP_CLI_TOKEN',
  'FLOWMUX_BUNDLED_CLI_PATH',
  'FLOWMUX_TEAM_JOB',
  'FLOWMUX_AGENT_INSTANCE_ID',
  'FLOWMUX_AGENT_HOST_EPOCH',
]
async function agentDirectory(provider, env = process.env) {
  if (process.platform === 'win32') return
  const { agentExecutable } = require('./team-check.cjs')
  const bin = await agentExecutable(env, acpChat.programs[provider] || provider)
  return bin && path.dirname(bin)
}
function chatEnv(provider, env = process.env, context = null) {
  const out = { ...env, FLOWMUX_CHAT_SESSION: '1' }
  for (const key of inherited) delete out[key]
  // A headless ACP pipe cannot complete a browser sign-in, as in GTK.
  if (provider === 'claude') out.CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING = 'true'
  if (provider === 'gemini') out.NO_BROWSER = 'true'
  if (context) {
    if (context.workspace) {
      out.FLOWMUX_WORKSPACE_ID = context.workspace
      out.FLOWMUX_TAB_ID = context.workspace
    }
    if (context.pane) out.FLOWMUX_PANE_ID = context.pane
    if (context.surface) out.FLOWMUX_SURFACE_ID = context.surface
    if (context.socket) out.FLOWMUX_SOCKET_PATH = context.socket
    if (context.cliToken) out.FLOWMUX_CLI_TOKEN = context.cliToken
    if (context.cli) out.FLOWMUX_BUNDLED_CLI_PATH = context.cli
    if (context.cliDir || context.agentDir) {
      const key = Object.keys(out).find((k) => k.toUpperCase() === 'PATH') || 'PATH'
      const dirs = [context.aliasDir, context.cliDir, context.agentDir].filter(Boolean)
      const existing = out[key] ? out[key].split(path.delimiter) : []
      out[key] = [...dirs, ...existing.filter(dir => !dirs.includes(dir))].join(path.delimiter)
    }
  }
  return out
}
// npm installs Windows commands as .cmd shims, which only cmd.exe can run.
// Search PATH as cmd.exe does, skipping relative entries.
function program(name, win = process.platform === 'win32', env = process.env) {
  if (!win) return { file: name }
  for (let dir of (env.PATH || env.Path || '').split(path.delimiter)) {
    dir = dir.replace(/^"(.*)"$/, '$1')
    if (!path.isAbsolute(dir)) continue
    for (const ext of ['.exe', '.cmd', '.bat']) {
      const file = path.join(dir, name + ext)
      if (fs.existsSync(file)) return { file, shell: ext !== '.exe' }
    }
  }
  return { file: name }
}
// A child started through cmd.exe needs its tree killed; killing cmd.exe alone
// would leave the agent.
function killChild(child, shell) {
  if (!shell) return child.kill()
  execFile('taskkill', ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true }, () => {})
}
function chat(deliver, spawnChild = spawn, readOptions = () => ({}), profile, onBegin) {
  const sessions = new Map()
  // One stdout read can contain hundreds of tokens. Keep every non-text event in order.
  let pendingText
  function flushText() {
    if (!pendingText) return
    const event = pendingText
    pendingText = null
    deliver(event)
  }
  function post(event) {
    const textOnly = typeof event.delta === 'string' && Object.keys(event).length === 2
    if (textOnly && pendingText && pendingText.chat === event.chat) {
      pendingText.delta += event.delta
      return
    }
    flushText()
    if (!textOnly) return deliver(event)
    pendingText = event
    queueMicrotask(flushText)
  }
  const shims = new WeakSet()
  const groups = new WeakSet()
  const kill = (child) => {
    if (!groups.has(child)) return killChild(child, shims.has(child))
    clineChat.killTree(child)
  }
  // A detached session whose process is still exiting, as GTK pauses its queue.
  const ending = new Map()
  // `lost` marks a connection that ended without the user ending it; the tab
  // then forgets its confirmed access, as GTK does when a chat goes offline.
  function close(id, force = false, lost = false) {
    const session = sessions.get(id)
    if (!session) return
    sessions.delete(id)
    post({ chatConnection: id, connected: false })
    const { child, rpc } = session
    rpc?.dispose()
    session.turn?.pending?.('unknown')
    session.turn = null
    if (session.approvalDir && child.exitCode == null && child.signalCode == null) {
      ending.set(id, session)
      child.once('close', () => {
        if (ending.get(id) === session) ending.delete(id)
      })
    }
    shutdown(child, force)
    if (lost) post({ chat: id, disconnected: true })
  }
  function shutdown(child, force = false) {
    if (force) kill(child)
    if (child.stdin.writableEnded) return
    child.stdin.end()
    if (child.exitCode == null && child.signalCode == null) {
      const timer = setTimeout(() => kill(child), 2000)
      timer.unref()
      child.once('close', () => clearTimeout(timer))
    }
  }
  function complete(session, reason) {
    const { id, provider, turn, child } = session
    if (!turn || sessions.get(id) !== session) return
    turn.pending?.('unknown')
    session.turn = null
    const update = (data) => post({ chat: id, ...data })
    const dead = !child.stdin.writable || child.exitCode != null || child.signalCode != null
    if (turn.settings.switched && !session.thread && !reason) reason = 'Agent did not return a session ID.'
    // A failed answer does not end the work Claude runs in the background.
    if ((reason && !session.rpc?.running?.()) || !session.persistent || dead)
      close(id, !!reason, (!!reason && !turn.stopped) || (session.persistent && dead))
    if (turn.settings.connectOnly) {
      update({ connection: reason ? 'error' : session.persistent ? 'connected' : 'checked',
        connectionError: reason || '' })
      return
    }
    const elapsed = Math.floor((performance.now() - turn.start) / 1000)
    // Providers report a failure as a reason. A turn they completed can lack text,
    // for example after only using tools, and stays part of the conversation.
    // An automatic turn that only took a decision has nothing to add.
    if (!reason && !turn.stopped && !turn.transcript.length && !turn.partial &&
        !(turn.automatic && turn.receipts)) {
      turn.transcript.push('Finished without a written reply.')
      update({ text: turn.transcript[0] })
    }
    if (session.thread && (turn.stopped || reason)) {
      const outcome = turn.stopped ? 'Stopped' : dead ? 'Disconnected' : 'Failed'
      update({ sessionId: session.thread, confirmed: session.confirmedThread === session.thread, outcome, elapsed })
    }
    if (turn.stopped) {
      update({ name: provider, status: 'idle', activity: 'Stopped' })
      return
    }
    if (!reason && !turn.transcript.length && turn.partial) {
      turn.transcript.push(turn.partial)
      update({ text: turn.partial })
    }
    if (!reason && turn.transcript.length && session.thread)
      update({
        sessionId: session.thread,
        stats: {
          context: turn.context,
          usage: turn.usage,
          usageTotal: turn.usageTotal,
          owner: turn.owner,
          elapsed,
        },
        turn: {
          prompt: turn.prompt,
          ...(turn.settings.switched && { switched: turn.settings.switched }),
          at: turn.at,
          ...(turn.settings.imageIds?.length ? { imageIds: turn.settings.imageIds } : {}),
          ...(turn.automatic ? { automatic: true } : {}),
          ...(turn.receipts ? { receipts: turn.receipts } : {}),
          answer: turn.transcript.join('\n\n'),
          ...(turn.steers.length ? { steers: turn.steers, parts: turn.transcript } : {}),
          ...(turn.checkpoint ? { checkpoint: turn.checkpoint } : {}),
          ...(turn.usageId ? { usageId: turn.usageId } : {}),
          ...(turn.filesFrom ? { filesFrom: turn.filesFrom } : {}),
          ...(turn.pulls?.size ? { pulls: [...turn.pulls] } : {}),
        },
      })
    update({ name: provider, status: reason ? 'blocked' : 'done', error: reason || null, elapsed })
  }
  function connect(id, provider, cwd, args, plan, access, cliContext) {
    let bin = program(acpChat.programs[provider] || provider)
    if (provider === 'cline') bin = clineChat.directProgram(bin, program('node'))
    // Preserve JSON as one argument through a Windows command shim. The role
    // labels above exclude shell expansion characters and embedded quotes.
    if (bin.shell && provider === 'agy' && args[0] === '--settings')
      args[1] = '"' + args[1].replaceAll('"', '\\"') + '"'
    const options = {
      cwd,
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'pipe'],
      env: chatEnv(provider, process.env, cliContext),
      ...(bin.shell ? { shell: true } : {}),
    }
    // A surface may outlive several providers. Only its current process owns this binding.
    const instance = cliContext?.socket && cliContext.surface === id ? randomUUID() : undefined
    if (instance) options.env.FLOWMUX_CHAT_INSTANCE = instance
    const clineAcp = provider === 'cline' && args[0] === '--acp'
    const launched =
      provider === 'cline' && !clineAcp && clineChat.launch(spawnChild, bin, args, options)
    const child = launched
      ? launched.child
      : spawnChild(
          bin.shell ? `"${bin.file}"` : bin.file,
          clineAcp ? [...bin.prefix, ...args] : args,
          options,
        )
    if (bin.shell) shims.add(child)
    if (launched) groups.add(child)
    const session = {
      id,
      instance,
      provider,
      cwd,
      plan,
      access,
      child,
      persistent: clineAcp || persistent(provider),
      approvalDir: launched?.dir,
      turn: null,
      pending: 0,
    }
    if (provider === 'codex')
      session.rpc = require('./codex.cjs').codex(child, (prompt) => {
        if (sessions.get(id) !== session || session.turn) return
        return begin(session, prompt, { plan, access }, true)
      })
    else if (session.persistent) session.rpc = acpChat.acp(child, provider)
    // Claude's own turns, between the user's, while it has background work.
    session.background = {
      automatic: (prompt) => {
        if (sessions.get(id) !== session || session.turn) return
        const { plan, access, trackUsage } = session
        return begin(session, prompt, { plan, access, trackUsage }, true)
      },
      note: ({ work, limit }) => sessions.get(id) === session &&
        (work || limit) && post({ chat: id, ...(work ? { work } : { limit }) }),
      release: () => {
        if (sessions.get(id) === session && !session.turn) close(id)
      },
    }
    sessions.set(id, session)
    post({ chatConnection: id, connected: true })
    // Only the current transport may report results. An old process can exit
    // after a replacement has already been started for the same tab.
    function fail(reason) {
      if (sessions.get(id) !== session) return
      // Nothing it ran in the background can go on.
      if (provider === 'claude') session.rpc?.dispose()
      if (session.turn) complete(session, reason)
      else close(id, true, true)
    }
    child.on('error', (e) => fail(e.message))
    child.stdin.on('error', (e) => fail(e.message))
    child.stderr.on('data', (b) => {
      if (session.turn) session.turn.error = (session.turn.error + b.toString()).slice(-1600)
    })
    child.stdout.on('data', (b) => {
      // Bound one unterminated line, so a broken agent cannot use all memory. A
      // long turn can stream any amount of output in smaller events. Codex sends
      // a whole file change in one line; a generated file has reached 56 MiB.
      const end = b.lastIndexOf(10)
      session.pending = end < 0 ? session.pending + b.length : b.length - end - 1
      if (session.pending > maxLine) fail('Chat response too large')
    })
    createInterface({ input: child.stdout }).on('line', (line) => {
      if (sessions.get(id) !== session) return
      let event
      try {
        event = JSON.parse(line)
      } catch {
        return
      }
      try {
        session.rpc.receive(event)
      } catch (e) {
        fail(e.message)
      }
    })
    child.on('close', async (code, signal) => {
      if (child.oomKilled && await child.oomKilled) {
        if (sessions.get(id) !== session) return
        const reason = 'This chat ran out of memory. Reconnect to continue.'
        if (!session.turn) post({ chat: id, status: 'blocked', error: reason })
        return fail(reason)
      }
      if (session.approvalDir) return session.rpc?.exited(code, signal, session.turn?.error)
      const turn = session.turn
      if (!turn?.finished) return fail(turn?.error || provider + ' connection closed')
      // Claude may finish before its bounded auth status query. Join only
      // when recording usage, without delaying streamed text or approvals.
      if (turn.usage) await turn.ownerLookup
      if (session.turn === turn) complete(session)
    })
    return session
  }
  function start(id, provider, cwd, prompt, resume, settings = {}) {
    let session = sessions.get(id)
    // One process at a time writes a session; the ending one may still be.
    if (resume && ending.get(id)?.thread === resume)
      throw Error('This chat is still ending its session.')
    if (
      !providers.includes(provider) ||
      session?.turn ||
      typeof prompt !== 'string' ||
      (!prompt.trim() && !settings.files?.length && !settings.connectOnly) ||
      prompt.length > maxPromptLength
    )
      throw Error('Invalid chat turn')
    const args = argumentsFor(provider, resume, settings)
    let input = prompt
    if (settings.switched) {
      if (resume || settings.connectOnly || !['codex', 'claude'].includes(provider))
        throw Error('Switching requires a fresh chat session.')
      input = require('./agent-switch.cjs').switchInput(prompt, settings.switchContext)
    }
    if (provider === 'cline') {
      if (prompt.includes('\0')) throw Error('Cline chat does not accept NUL characters.')
      if (!settings.clineAcp) {
        if (settings.connectOnly) throw Error('Connect requires a Cline version with ACP support.')
        if (settings.files?.length || settings.images?.length || settings.imageIds?.length)
          throw Error('Cline image attachments require an image-capable ACP provider.')
        args.push('--', prompt)
      }
    }
    const plan = !!settings.plan
    const access = checkAccess(provider, settings.access)
    // A fork, a new conversation and a change of sandbox must never inherit
    // a previous thread's permissions. Codex itself retains session grants.
    if (
      session &&
      (!session.persistent ||
        session.provider !== provider ||
        session.cwd !== cwd ||
        // Claude changes its mode in place, except to one it was not started for.
        ((session.plan !== plan || session.access !== access) &&
          (provider !== 'claude' || access === 'bypassPermissions')) ||
        session.roles !== JSON.stringify(settings.orchestrator) ||
        !resume ||
        session.thread !== resume ||
        !session.child.stdin.writable ||
        session.child.exitCode != null ||
        session.child.signalCode != null)
    ) {
      close(id)
      session = null
    }
    session ??= connect(id, provider, cwd, args, plan, access, settings.cliContext)
    Object.assign(session, { plan, access, trackUsage: settings.trackUsage })
    session.roles = JSON.stringify(settings.orchestrator)
    session.thread = resume
    const { context, emit, finish } = begin(session, prompt, settings, false, input)
    try {
      if (session.persistent) session.rpc.start(context, emit, finish)
      else if (provider === 'cline')
        session.rpc = clineChat.cline(
          session.child,
          session.approvalDir,
          context,
          emit,
          finish,
          kill,
        )
      else
        session.rpc = require('./claude.cjs').claude(
          session.child, context, emit, finish, parse, session.background)
    } catch (e) {
      finish(e.message)
    }
  }
  function begin(session, prompt, settings, automatic = false, input = prompt) {
    const { id, provider, cwd, thread: resume } = session
    const turn = {
      prompt,
      automatic,
      settings,
      steers: [],
      steerBytes: 0,
      transcript: [],
      error: '',
      partial: '',
      start: performance.now(),
      at: Date.now(),
    }
    session.turn = turn
    if (provider === 'claude' && settings.trackUsage)
      turn.ownerLookup = require('./usage.cjs').claudeOwner().then((owner) => (turn.owner = owner), () => {})
    function emit(msg) {
      if (!msg || sessions.get(id) !== session || session.turn !== turn) return
      if (msg.image) {
        const text = require('./tool-images.cjs').save(profile, cwd, msg.image, turn.images ??= new Set())
        if (!text) return
        if (turn.partial) emit({ text: turn.partial })
        msg = { text }
      }
      if (msg.steerReady !== undefined) {
        turn.key = msg.steerReady && !turn.stopped ? randomUUID() : null
        msg.steerKey = turn.key
        delete msg.steerReady
      }
      if (msg.pulls) {
        turn.pulls ??= new Set()
        for (const url of msg.pulls) {
          if (turn.pulls.size >= 20) break
          turn.pulls.add(url)
        }
        return
      }
      if (msg.filesFrom) {
        // A steer may be echoed after the original prompt.
        if (provider === 'claude') turn.filesFrom ??= msg.filesFrom
        return
      }
      if (msg.checkpoint) {
        if (/^[\w-]{1,128}$/.test(msg.checkpoint)) turn.checkpoint = msg.checkpoint
        return
      }
      if ('owner' in msg) {
        turn.owner = msg.owner
        return
      }
      if (msg.usageTotal) turn.usageTotal = msg.usageTotal
      if (msg.usageId) turn.usageId = msg.usageId
      if (msg.usage) turn.usage = msg.usage
      if (msg.context) turn.context = msg.context
      if (msg.sessionId) {
        session.thread = msg.sessionId
        session.confirmedThread = msg.sessionId
      }
      if (msg.receipt) appendReceipt(turn, savedReceipt(msg.receipt))
      if (msg.delta) turn.partial += msg.delta
      if (msg.text) {
        turn.transcript.push(msg.text)
        turn.partial = ''
      }
      if (msg.error) {
        turn.error = msg.error
        return
      }
      post({ chat: id, ...msg, ...(settings.connectOnly ? { connection: 'connecting' } : {}) })
    }
    // Read the saved preference at decision time, never from turn input.
    function autoAllow() {
      const { child } = session
      if (
        sessions.get(id) !== session ||
        session.turn !== turn ||
        turn.finished ||
        turn.stopped ||
        session.plan ||
        !child.stdin.writable ||
        child.killed ||
        child.exitCode != null ||
        child.signalCode != null
      )
        return false
      const options = readOptions()
      const agent =
        provider === 'codex'
          ? 'Codex'
          : provider === 'claude'
            ? 'Claude'
            : provider === 'cline'
              ? 'Cline'
              : acpChat.names[provider]
      return (
        agent !== null &&
        options.chat_auto_allow === true &&
        Array.isArray(options.chat_auto_allow_agents) &&
        options.chat_auto_allow_agents.includes(agent)
      )
    }
    const context = { cwd, resume, settings, input, autoAllow }
    const finish = (reason) => {
      if (session.turn !== turn) return
      // The process that runs background work also takes the next turn.
      if (provider === 'claude') session.persistent = !!session.rpc?.running()
      if (provider === 'claude' && !reason && !session.persistent) {
        // Wait for the one-shot CLI to flush its transcript before a queued
        // submission resumes the same session or the user forks it.
        turn.finished = true
        shutdown(session.child)
      } else complete(session, reason)
    }
    if (!settings.connectOnly) {
      onBegin?.(id, provider, cwd, resume, { body: prompt, own: true, files: settings.imageIds,
        ...(settings.switched && { switched: settings.switched }), ...(automatic && { automatic }) })
      emit({ status: 'working', name: provider, ...(automatic ? { automatic: prompt } : {}) })
    }
    return { context, emit, finish }
  }
  return {
    start,
    matches(id, instance, provider, thread) {
      const s = sessions.get(id)
      return !!instance && s?.instance === instance && s.provider === provider &&
        s.child.exitCode == null && s.child.signalCode == null && !s.child.killed &&
        (thread == null || (provider === 'codex' && !!thread && thread === s.confirmedThread))
    },
    busy: (id) => !!sessions.get(id)?.turn,
    refreshPermissions() {
      for (const session of sessions.values()) if (session.turn) session.rpc.refreshPermissions()
    },
    steer(id, key, message) {
      const session = sessions.get(id),
        turn = session?.turn
      if (
        !turn?.key ||
        turn.key !== key ||
        turn.stopped ||
        turn.finished ||
        turn.pending ||
        typeof message?.prompt !== 'string' ||
        message.prompt.length > maxPromptLength ||
        !compatible(turn.settings, message)
      )
        throw Error('The running turn cannot take this message.')
      const bytes = Buffer.byteLength(message.prompt)
      if (turn.steers.length >= 200 || turn.steerBytes + bytes > 8 * 1024 * 1024)
        throw Error('This turn has reached the additional input limit. Send as a new turn.')
      const after = turn.transcript.length
      return new Promise((resolve, reject) => {
        function settle(status, error) {
          if (turn.pending !== settle) return
          turn.pending = null
          if (status === 'accepted') {
            turn.steerBytes += bytes
            turn.steers.push({
              after,
              prompt: message.prompt,
              at: Date.now(),
              ...(message.imageIds?.length ? { imageIds: message.imageIds } : {}),
            })
          }
          resolve({ status, error })
        }
        turn.pending = settle
        try {
          session.rpc.steer(
            message.prompt,
            session.provider === 'claude' ? message.images : message.files,
            settle,
          )
        } catch (e) {
          turn.pending = null
          reject(e)
        }
      })
    },
    answer(id, key, label, answers) {
      const session = sessions.get(id)
      if (!session?.turn || session.turn.stopped) throw Error('No pending request')
      session.rpc.answer(key, label, answers)
    },
    stopTask(id, task) {
      const session = sessions.get(id)
      if (!session?.rpc?.stopTask) throw Error('No active child task.')
      session.rpc.stopTask(task)
    },
    stop(id) {
      const session = sessions.get(id)
      if (!session?.turn || session.turn.stopped || session.turn.finished) return
      session.turn.stopped = true
      session.turn.key = null
      post({ chat: id, steerKey: null })
      if (session.rpc.interrupt) {
        try {
          // Claude ends with its process unless background work needs it.
          if (session.rpc.interrupt() === false) complete(session, 'Stopped')
        } catch (e) {
          complete(session, e.message)
        }
      } else complete(session, 'Stopped')
    },
    // Resolves once the agent process has exited.
    detach(id, switching = false) {
      const session = sessions.get(id)
      if (session?.turn) throw Error('Wait for the current turn to finish')
      if (switching && session?.rpc?.running?.())
        throw Error('Wait for background work to finish before switching agents.')
      close(id)
      const child = session?.child
      if (!child || child.exitCode != null || child.signalCode != null) return Promise.resolve()
      ending.set(id, session)
      return new Promise((resolve) =>
        child.once('close', () => {
          if (ending.get(id) === session) ending.delete(id)
          resolve()
        }),
      )
    },
    prune(ids) {
      for (const [id, session] of sessions) if (!ids.has(id)) close(id, !!session.turn)
    },
  }
}
module.exports = { chat, parse, argumentsFor, providers, agentDirectory, chatEnv, program, killChild }
