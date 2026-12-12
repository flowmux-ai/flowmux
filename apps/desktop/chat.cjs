// SPDX-License-Identifier: GPL-3.0-or-later
// One explicitly submitted turn per process. Prompts use stdin, never a shell command line.
const { spawn } = require('node:child_process')
const { createInterface } = require('node:readline')
function parse(provider, event) {
  if (provider !== 'claude') return null
  if (event.type === 'system' && event.subtype === 'init') {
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
function argumentsFor(provider, resume, { model, effort, plan, forkFrom, forkAt } = {}) {
  if (resume && !/^[a-zA-Z0-9_][\w-]{0,127}$/.test(resume)) throw Error('Invalid session')
  const flags = []
  if (plan && provider === 'claude') flags.push('--permission-mode', 'plan')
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
    if (!/^[a-zA-Z0-9][a-zA-Z0-9_./:-]{0,99}$/.test(model)) throw Error('Invalid model name')
    flags.push('--model', model)
  }
  if (effort) {
    if (!['low', 'medium', 'high', 'xhigh'].includes(effort)) throw Error('Invalid effort')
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
      ...flags,
      ...(resume && !forkFrom ? ['--resume', resume] : []),
    ]
  return ['app-server']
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
    let rpc,
      completed = false
    running.set(id, {
      child,
      answer(key, label, answers) {
        if (stopped || !rpc) throw Error('No pending request')
        rpc.answer(key, label, answers)
      },
      cancel() {
        rpc?.dispose()
        stopped = true
        child.kill()
      },
    })
    let error = '',
      stopped = false,
      sessionId = resume,
      checkpoint,
      partial = '',
      transcript = [],
      total = 0,
      reply = false
    const update = (data) => post({ chat: id, ...data })
    function receive(msg) {
      if (msg?.checkpoint) {
        if (/^[\w-]{1,128}$/.test(msg.checkpoint)) checkpoint = msg.checkpoint
        return
      }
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
      if (total > 8 * 1024 * 1024) {
        error = 'Chat response too large'
        child.kill()
      }
    })
    createInterface({ input: child.stdout }).on('line', (line) => {
      if (stopped || !running.has(id) || total > 8 * 1024 * 1024) return
      let event
      try {
        event = JSON.parse(line)
      } catch {
        return
      }
      try {
        rpc.receive(event)
      } catch (e) {
        error = e.message
        rpc.dispose()
        child.kill()
      }
    })
    child.on('close', (code) => {
      rpc?.dispose()
      if (running.get(id)?.child !== child) return
      code = completed ? 0 : 1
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
        update({
          sessionId,
          turn: { prompt, answer: transcript.join('\n\n'), ...(checkpoint ? { checkpoint } : {}) },
        })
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
    const body = refs.length
      ? input + '\n\nAttached local files:\n' + refs.map((f) => JSON.stringify(f)).join('\n')
      : input
    function finish(reason) {
      if (reason) error = reason
      else completed = true
      child.stdin.end()
      const kill = setTimeout(() => child.kill(), 2000)
      kill.unref()
      child.once('close', () => clearTimeout(kill))
    }
    const context = { cwd, resume, settings, input: body }
    rpc =
      provider === 'codex'
        ? require('./codex.cjs').codex(child, context, receive, finish)
        : require('./claude.cjs').claude(child, context, receive, finish, parse)
  }
  return {
    start,
    busy: (id) => running.has(id),
    answer(id, key, label, answers) {
      const turn = running.get(id)
      if (!turn) throw Error('No pending request')
      turn.answer(key, label, answers)
    },
    stop(id) {
      running.get(id)?.cancel()
    },
    prune(ids) {
      for (const [id, turn] of running)
        if (!ids.has(id)) {
          running.delete(id)
          turn.cancel()
        }
    },
  }
}
module.exports = { chat, parse, argumentsFor }
