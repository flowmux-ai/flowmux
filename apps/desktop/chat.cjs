// SPDX-License-Identifier: GPL-3.0-or-later
// One explicitly submitted turn per process. Prompts use stdin, never a shell command line.
const { spawn } = require('node:child_process')
const { createInterface } = require('node:readline')
function parse(provider, event) {
  if (provider === 'codex') {
    if (event.type === 'thread.started') return { sessionId: event.thread_id }
    if (event.type === 'item.completed' && event.item?.type === 'agent_message')
      return { text: event.item.text }
    if (event.type === 'item.started' && event.item?.type !== 'agent_message') {
      const item = event.item
      const action =
        item?.type === 'command_execution'
          ? item.command
          : item?.type === 'mcp_tool_call'
            ? item.tool
            : item?.type === 'file_change'
              ? 'Editing files'
              : null
      if (action) return { activity: String(action).slice(0, 400) }
    }
    if (event.type === 'error') return { error: event.message || 'Provider error' }
    if (event.type === 'turn.completed') return { usage: event.usage }
    if (event.type === 'turn.failed') return { error: event.error?.message || 'Turn failed' }
  } else if (event.type === 'system' && event.subtype === 'init') {
    return { sessionId: event.session_id, model: event.model }
  } else if (event.type === 'stream_event') {
    const e = event.event
    if (e?.delta?.type === 'text_delta') return { delta: e.delta.text }
    if (e?.content_block?.type === 'tool_use') return { activity: e.content_block.name }
  } else if (event.type === 'result') {
    return {
      sessionId: event.session_id,
      usage: event.usage,
      ...(event.is_error ? { error: event.result } : { text: event.result }),
    }
  }
  return null
}
function argumentsFor(provider, resume, { model, effort, files = [], plan, forkFrom } = {}) {
  if (resume && !/^[a-zA-Z0-9_][\w-]{0,127}$/.test(resume)) throw Error('Invalid session')
  const flags = []
  if (plan) {
    if (provider === 'claude') flags.push('--permission-mode', 'plan')
    else flags.push('-c', 'sandbox_mode="read-only"')
  }
  if (forkFrom) {
    const { uuid } = require('./fork.cjs')
    if (provider !== 'claude' || !uuid.test(forkFrom) || !uuid.test(resume) || resume === forkFrom)
      throw Error('Invalid fork')
    flags.push('--resume', forkFrom, '--fork-session', '--session-id', resume)
  }
  if (model) {
    if (!/^[a-zA-Z0-9][a-zA-Z0-9_./:-]{0,99}$/.test(model)) throw Error('Invalid model name')
    flags.push('--model', model)
  }
  if (effort) {
    if (!['low', 'medium', 'high', 'xhigh'].includes(effort)) throw Error('Invalid effort')
    if (provider === 'codex') flags.push('-c', 'model_reasoning_effort="' + effort + '"')
    else flags.push('--effort', effort)
  }
  if (provider === 'claude')
    return [
      '-p',
      '--output-format',
      'stream-json',
      '--verbose',
      '--include-partial-messages',
      ...flags,
      ...(resume && !forkFrom ? ['--resume', resume] : []),
    ]
  const images = files
    .filter((f) => /\.(png|jpe?g|webp|gif)$/i.test(f))
    .flatMap((f) => ['--image', f])
  return [
    'exec',
    ...(resume ? ['resume'] : []),
    '--json',
    ...flags,
    ...(resume ? [resume] : []),
    ...images,
    '--',
    '-',
  ]
}
function chat(post, spawnChild = spawn) {
  const running = new Map()
  function start(id, provider, cwd, prompt, resume, settings = {}) {
    if (
      !['codex', 'claude'].includes(provider) ||
      running.has(id) ||
      !prompt?.trim() ||
      prompt.length > 100000
    )
      throw Error('Invalid chat turn')
    const args = argumentsFor(provider, resume, settings)
    const child = spawnChild(provider, args, {
      cwd,
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'pipe'],
    })
    running.set(id, {
      child,
      cancel() {
        stopped = true
        child.kill()
      },
    })
    let error = '',
      stopped = false,
      sessionId = resume,
      partial = '',
      transcript = [],
      total = 0,
      reply = false
    const update = (data) => post({ chat: id, ...data })
    function receive(line) {
      try {
        const msg = parse(provider, JSON.parse(line))
        if (msg?.sessionId) sessionId = msg.sessionId
        if (msg?.delta) partial += msg.delta
        if (msg?.text) {
          reply = true
          transcript.push(msg.text)
          partial = ''
        }
        if (msg?.error) {
          error = msg.error
          return
        }
        if (msg) update(msg)
      } catch {
        /* CLI diagnostics are not a chat message. */
      }
    }
    update({ status: 'working', name: provider })
    child.on('error', (e) => {
      error = e.message
    })
    child.stdin.on('error', () => {})
    child.stderr.on('data', (b) => {
      error = (error + b.toString()).slice(-1600)
    })
    child.stdout.on('data', (b) => {
      total += b.length
      if (total > 8 * 1024 * 1024) child.kill()
    })
    createInterface({ input: child.stdout }).on('line', receive)
    child.on('close', (code) => {
      if (running.get(id)?.child !== child) return
      running.delete(id)
      if (stopped) {
        update({ name: provider, status: 'idle', activity: 'Stopped' })
        return
      }
      if (partial && !reply && !code) {
        reply = true
        transcript.push(partial)
        update({ text: partial })
      }
      if (!code && reply && sessionId)
        update({ sessionId, turn: { prompt, answer: transcript.join('\n\n') } })
      update({
        name: provider,
        status: code || !reply ? 'blocked' : 'done',
        error: code || !reply ? error || 'No response from ' + provider : null,
      })
    })
    const refs =
      settings.files?.filter((f) => provider !== 'codex' || !/\.(png|jpe?g|webp|gif)$/i.test(f)) ||
      []
    const input =
      settings.plan && provider === 'codex'
        ? 'Plan only. Investigate the request and present a concrete plan. Do not change files.\n\n' +
          prompt
        : prompt
    child.stdin.end(
      refs.length
        ? input + '\n\nAttached local files:\n' + refs.map((f) => JSON.stringify(f)).join('\n')
        : input,
    )
  }
  return {
    start,
    busy: (id) => running.has(id),
    stop(id) {
      running.get(id)?.cancel()
    },
    prune(ids) {
      for (const [id, { child }] of running)
        if (!ids.has(id)) {
          running.delete(id)
          child.kill()
        }
    },
  }
}
module.exports = { chat, parse, argumentsFor }
