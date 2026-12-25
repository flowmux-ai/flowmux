// SPDX-License-Identifier: GPL-3.0-or-later
// Use the same provider forks as flowmux-daemon/src/chat_runtime. Forking
// must never submit a prompt, silently replay the transcript, or resume the parent.
const { createInterface } = require('node:readline')
const { randomUUID } = require('node:crypto')
const { spawn } = require('node:child_process')
const uuid = /^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i
function fork(parent, spawnChild = spawn, forkAt) {
  const { cwd, provider, sessionId: parentId } = parent
  if (parent.pendingFork) throw Error('Send a message in this branch before forking again.')
  const metadata = { cwd, provider, parentId, updated: Date.now() }
  if (forkAt !== undefined) {
    if (
      typeof forkAt !== 'string' ||
      !/^\w[\w-]{0,127}$/.test(forkAt) ||
      (provider === 'claude' && !uuid.test(forkAt))
    )
      throw Error('Invalid fork checkpoint')
    metadata.forkAt = forkAt
  }
  if (provider === 'claude') {
    if (!uuid.test(parentId)) throw Error('Invalid Claude session ID')
    // The copy goes on counting from its parent's cost.
    const usageTotal = forkAt === undefined ? parent.usageTotal : undefined
    return { ...metadata, sessionId: randomUUID(), pendingFork: true, ...(usageTotal && { usageTotal }) }
  }
  if (provider !== 'codex') throw Error('Unsupported provider')
  return forkCodex(metadata, spawnChild)
}
async function forkCodex(metadata, spawnChild) {
  const { cwd, parentId, forkAt } = metadata
  const { program, agentDirectory, chatEnv, killChild } = require('./chat.cjs')
  const agentDir = await agentDirectory('codex')
  return new Promise((resolve, reject) => {
    const bin = program('codex')
    const child = spawnChild(bin.shell ? `"${bin.file}"` : bin.file, ['app-server'], {
      env: chatEnv('codex', process.env, { agentDir }),
      ...(bin.shell ? { shell: true } : {}),
      cwd,
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'ignore'],
    })
    let ended = false,
      bytes = 0,
      initialized = false
    const timeout = setTimeout(
      () => finish(Error('Timed out while forking the Codex thread')),
      20000,
    )
    function finish(error, value) {
      if (ended) return
      ended = true
      clearTimeout(timeout)
      child.stdin.end()
      if (child.exitCode === null) {
        const kill = setTimeout(() => killChild(child, bin.shell), 1000)
        kill.unref()
        child.once('close', () => clearTimeout(kill))
      }
      if (error) reject(error)
      else resolve(value)
    }
    const write = (method, params, id) =>
      child.stdin.write(JSON.stringify({ method, params, id }) + '\n')
    child.on('error', finish)
    child.stdin.on('error', finish)
    child.on('close', () => finish(Error('Codex closed before returning a forked session.')))
    child.stdout.on('data', (chunk) => {
      bytes += chunk.length
      if (bytes > 8 * 1024 * 1024) finish(Error('Codex fork response too large'))
    })
    createInterface({ input: child.stdout }).on('line', (line) => {
      if (ended) return
      try {
        const event = JSON.parse(line)
        if (event.method || event.id !== (initialized ? 2 : 1)) return
        if (event.error) return finish(Error(event.error.message || 'Cannot fork session'))
        if (!initialized) {
          initialized = true
          write('initialized', {})
          write(
            'thread/fork',
            {
              threadId: parentId,
              lastTurnId: forkAt,
              cwd,
              excludeTurns: true,
              approvalPolicy: 'on-request',
              approvalsReviewer: 'user',
              sandbox: 'workspace-write',
            },
            2,
          )
          return
        }
        const sessionId = event.result?.thread?.id
        if (!uuid.test(sessionId) || sessionId === parentId)
          return finish(Error('Missing new thread ID'))
        finish(null, { ...metadata, sessionId })
      } catch (error) {
        finish(error)
      }
    })
    write(
      'initialize',
      {
        clientInfo: {
          name: 'flowmux',
          title: 'Flowmux',
          version: require('./package.json').version,
        },
        capabilities: { experimentalApi: true },
      },
      1,
    )
  })
}
module.exports = { fork, uuid }
