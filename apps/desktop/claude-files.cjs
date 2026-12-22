// SPDX-License-Identifier: GPL-3.0-or-later
// Claude exits after every desktop turn. Reopen its original session solely
// for the SDK's rewind control messages. Never replay a user prompt here.
const { spawn } = require('node:child_process')
const { randomUUID } = require('node:crypto')
const { createInterface } = require('node:readline')
const { uuid } = require('./fork.cjs')

async function rewindFiles({ provider, sessionId, cwd }, message, confirm, spawnChild = spawn) {
  if (provider !== 'claude' || !uuid.test(sessionId) || !uuid.test(message))
    throw Error('Invalid Claude file checkpoint.')
  const { argumentsFor, agentDirectory, chatEnv, program, killChild } = require('./chat.cjs')
  const bin = program('claude')
  const child = spawnChild(
    bin.shell ? '"' + bin.file + '"' : bin.file,
    argumentsFor('claude', sessionId),
    {
      cwd,
      env: chatEnv('claude', process.env, { agentDir: await agentDirectory('claude') }),
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'ignore'],
      ...(bin.shell ? { shell: true } : {}),
    },
  )
  let pending,
    failure,
    bytes = 0
  function fail(error) {
    failure ??= error
    pending?.reject(failure)
  }
  child.on('error', fail)
  child.on('close', () => fail(Error('Claude closed before confirming the file restore.')))
  child.stdin.on('error', fail)
  child.stdout.on('data', (chunk) => {
    bytes += chunk.length
    if (bytes > 8 * 1024 * 1024) fail(Error('Claude file history is too large.'))
  })
  const lines = createInterface({ input: child.stdout })
  lines.on('line', (line) => {
    if (!pending) return
    let event
    try {
      event = JSON.parse(line)
    } catch {
      return
    }
    const reply = event?.response
    if (event?.type !== 'control_response' || reply?.request_id !== pending.id) return
    if (reply.subtype !== 'success' || reply.response?.canRewind === false)
      return fail(
        Error(reply.error || reply.response?.error || 'Claude has no saved copy of these files.'),
      )
    pending.resolve(reply.response)
  })
  async function control(request) {
    if (failure) throw failure
    const id = randomUUID()
    const timeout = setTimeout(() => fail(Error('Claude did not confirm the file restore.')), 30000)
    try {
      return await new Promise((resolve, reject) => {
        pending = { id, resolve, reject }
        child.stdin.write(
          JSON.stringify({ type: 'control_request', request_id: id, request }) + '\n',
        )
      })
    } finally {
      pending = null
      clearTimeout(timeout)
    }
  }
  try {
    await control({ subtype: 'initialize', hooks: {} })
    const request = { subtype: 'rewind_files', user_message_id: message }
    const preview = await control({ ...request, dry_run: true })
    if (
      preview?.canRewind !== true ||
      !Array.isArray(preview.filesChanged) ||
      !preview.filesChanged.every((s) => typeof s === 'string' && s.length)
    )
      throw Error('Claude could not preview the affected files.')
    if (!(await confirm(preview.filesChanged))) return false
    if (!preview.filesChanged.length) return true
    const result = await control({ ...request, dry_run: false })
    if (result?.canRewind !== true || result.skippedLinks)
      throw Error(
        'Claude could not restore every file. Check the working directory before continuing.',
      )
    return true
  } finally {
    lines.close()
    child.stdin.end()
    if (child.exitCode == null && child.signalCode == null && child.pid) {
      const timeout = setTimeout(() => killChild(child, bin.shell), 2000)
      timeout.unref()
      child.once('close', () => clearTimeout(timeout))
    }
  }
}
module.exports = { rewindFiles }
