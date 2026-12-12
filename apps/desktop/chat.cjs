// SPDX-License-Identifier: GPL-3.0-or-later
// One explicitly submitted turn per process. Prompts use stdin, never a shell command line.
const { spawn } = require('node:child_process')
const { createInterface } = require('node:readline')
function parse(provider, event) {
  if (provider === 'codex') {
    if (event.type === 'thread.started') return { sessionId: event.thread_id }
    if (event.type === 'item.completed' && event.item?.type === 'agent_message')
      return { text: event.item.text }
    if (event.type === 'turn.completed') return { usage: event.usage }
    if (event.type === 'turn.failed') return { error: event.error?.message || 'Turn failed' }
  } else if (event.type === 'result') {
    return {
      sessionId: event.session_id,
      usage: event.usage,
      ...(event.is_error ? { error: event.result } : { text: event.result }),
    }
  }
  return null
}
function chat(post) {
  const running = new Map()
  function start(id, provider, cwd, prompt, resume) {
    if (
      !['codex', 'claude'].includes(provider) ||
      running.has(id) ||
      !prompt?.trim() ||
      prompt.length > 100000
    )
      throw Error('Invalid chat turn')
    if (resume && !/^[\w-]{1,128}$/.test(resume)) throw Error('Invalid session')
    const args =
      provider === 'codex'
        ? ['exec', ...(resume ? ['resume'] : []), '--json', ...(resume ? [resume] : []), '-']
        : ['-p', '--output-format', 'json', ...(resume ? ['--resume', resume] : [])]
    const child = spawn(provider, args, { cwd, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] })
    running.set(id, child)
    let error = '',
      out = '',
      total = 0,
      reply = false
    const update = (data) => post({ chat: id, ...data })
    function receive(line) {
      try {
        const msg = parse(provider, JSON.parse(line))
        if (msg?.text) reply = true
        if (msg?.error) error = msg.error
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
    if (provider === 'codex') createInterface({ input: child.stdout }).on('line', receive)
    else
      child.stdout.setEncoding('utf8').on('data', (b) => {
        out += b
      })
    child.on('close', (code) => {
      if (running.get(id) !== child) return
      running.delete(id)
      if (provider === 'claude') receive(out)
      update({
        name: provider,
        status: code || !reply ? 'blocked' : 'done',
        error: code || !reply ? error || 'No response from ' + provider : null,
      })
    })
    child.stdin.end(prompt)
  }
  return {
    start,
    stop(id) {
      running.get(id)?.kill()
    },
    prune(ids) {
      for (const [id, child] of running)
        if (!ids.has(id)) {
          running.delete(id)
          child.kill()
        }
    },
  }
}
module.exports = { chat, parse }
