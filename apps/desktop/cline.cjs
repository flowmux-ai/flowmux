// SPDX-License-Identifier: GPL-3.0-or-later
// cline-sr streams JSON for one turn and exchanges tool decisions through files.
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { execFile } = require('node:child_process')
const { stripVTControlCharacters } = require('node:util')
const { promptQueue } = require('./prompts.cjs')
const str = (v) => (typeof v === 'string' ? v : '')
const validSession = (id) =>
  typeof id === 'string' && /^[a-zA-Z0-9_][\w-]{0,127}$/.test(id) && !id.startsWith('conv_')
const readers = ['read_file', 'list_files', 'list_code_definition_names', 'search_files']
const automatic = [...readers, 'attempt_completion', 'new_task', 'fetch_instructions']

function killTree(child) {
  if (!child.pid) return
  if (process.platform === 'win32') {
    if (child.exitCode != null || child.signalCode != null) return
    return new Promise((resolve) => {
      execFile(
        'taskkill',
        ['/pid', String(child.pid), '/T', '/F'],
        { windowsHide: true, timeout: 5000 },
        (error) => {
          if (error && child.exitCode == null && child.signalCode == null) child.kill()
          resolve()
        },
      )
    })
  }
  try {
    process.kill(-child.pid, 'SIGKILL')
  } catch (error) {
    if (error.code !== 'ESRCH') child.kill('SIGKILL')
  }
}

// Resolve the JavaScript entry in a standard npm shim; never give a prompt to cmd.exe.
function directProgram(bin, node) {
  if (!bin.shell) return { file: bin.file, prefix: [] }
  const source = fs.readFileSync(bin.file, 'utf8')
  const match = source.length <= 65536 && source.match(/"%dp0%[\\/](node_modules[\\/][^"\r\n]+)"/i)
  const parts = match && match[1].split(/[\\/]/)
  if (
    !parts ||
    parts[0] !== 'node_modules' ||
    parts.some((p) => !/^[\w@.+-]+$/.test(p) || p === '..')
  )
    throw Error('Cline chat requires a native executable or a standard npm Node.js launcher.')
  const entry = path.join(path.dirname(bin.file), ...parts)
  if (!fs.statSync(entry).isFile()) throw Error('Cline JavaScript entry is unavailable.')
  const local = path.join(path.dirname(bin.file), 'node.exe')
  if (!fs.existsSync(local) && node.shell) throw Error('Cline chat requires a Node.js executable.')
  return { file: fs.existsSync(local) ? local : node.file, prefix: [entry] }
}

function launch(spawnChild, bin, args, options) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-cline-'))
  try {
    fs.chmodSync(dir, 0o700)
    const child = spawnChild(bin.file, [...bin.prefix, ...args], {
      ...options,
      detached: process.platform !== 'win32',
      env: {
        ...options.env,
        CLINE_TOOL_APPROVAL_MODE: 'desktop',
        CLINE_TOOL_APPROVAL_DIR: dir,
      },
    })
    child.once('close', () => {
      try {
        fs.rmSync(dir, { recursive: true, force: true })
      } catch (error) {
        child.emit('error', Error('Could not remove the Cline approval folder: ' + error.message))
      }
    })
    return { child, dir }
  } catch (error) {
    fs.rmSync(dir, { recursive: true, force: true })
    throw error
  }
}

function permission(request) {
  if (request.toolName === 'ask_followup_question') {
    const input = request.input
    if (!str(input?.question).trim() || input.question.length > 4096)
      throw Error('Invalid Cline question')
    const options = input.options ?? []
    if (!Array.isArray(options) || options.length > 64 || options.some((o) => !str(o?.label)))
      throw Error('Invalid Cline question options')
    return {
      title: 'Question from Cline',
      questions: [
        {
          title: input.question,
          options: options.map((o) => ({ label: o.label })),
          multiple: false,
          secret: false,
        },
      ],
      choices: [
        [
          'Answer',
          (answers) => {
            if (
              !Array.isArray(answers) ||
              answers.length !== 1 ||
              !str(answers[0]).trim() ||
              answers[0].length > 16384
            )
              throw Error('Answer every question before sending.')
            return { approved: true, reason: answers[0] }
          },
        ],
      ],
    }
  }
  const allow = { approved: true }
  return {
    title: 'Allow this tool?',
    detail: request.toolName + '\n\n' + JSON.stringify(request.input, null, 2),
    choices: [
      ['Allow', allow],
      ['Deny', { approved: false }],
    ],
    once: allow,
  }
}

function cline(child, dir, { resume, autoAllow }, emit, finish, kill) {
  let done = false,
    result,
    aborted = false,
    answer = '',
    thread = resume
  const tools = new Map(),
    pending = new Map(),
    seen = new Set()
  const identity = fs.lstatSync(dir)
  function checkDir() {
    const current = fs.lstatSync(dir)
    if (
      !current.isDirectory() ||
      current.isSymbolicLink() ||
      current.dev !== identity.dev ||
      current.ino !== identity.ino
    )
      throw Error('Cline approval folder changed')
  }
  function decide(id, decision) {
    const target = pending.get(id)
    if (!target) throw Error('This approval is no longer available')
    checkDir()
    const temp = path.join(dir, randomUUID() + '.tmp')
    try {
      fs.writeFileSync(temp, JSON.stringify(decision) + '\n', {
        flag: 'wx',
        mode: 0o600,
      })
      // An atomic rename replaces a symlink itself, never the file it points to.
      require('./profile.cjs').renameAtomic(temp, target)
    } finally {
      fs.rmSync(temp, { force: true, maxRetries: 4 })
    }
    pending.delete(id)
  }
  const queue = promptQueue('cline', emit, decide, autoAllow)
  function dispose() {
    if (done) return
    done = true
    clearInterval(timer)
    queue.clear()
    emit({ approval: null })
    pending.clear()
    for (const work of tools.values()) emit({ work: { ...work, running: false, failed: true } })
    tools.clear()
  }
  function end(error) {
    if (done) return
    dispose()
    finish(error)
  }
  function poll() {
    if (done) return
    try {
      checkDir()
      for (const name of fs.readdirSync(dir)) {
        const match = /^([\w-]{1,128})\.request\.([\w-]{1,128})\.json$/.exec(name)
        if (!match || seen.has(name)) continue
        if (seen.size >= 1024) throw Error('Too many Cline approval requests')
        const file = path.join(dir, name)
        const info = fs.lstatSync(file)
        if (!info.isFile() || info.isSymbolicLink() || info.size > 1024 * 1024)
          throw Error('Invalid Cline approval file')
        let request, fd
        try {
          fd = fs.openSync(
            file,
            fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW || 0) | (fs.constants.O_NONBLOCK || 0),
          )
          const opened = fs.fstatSync(fd)
          if (!opened.isFile() || opened.size > 1024 * 1024 || opened.ino !== info.ino)
            throw Error('Invalid Cline approval file')
          const buffer = Buffer.alloc(opened.size + 1)
          const length = fs.readSync(fd, buffer)
          if (length > 1024 * 1024) throw Error('Invalid Cline approval file')
          request = JSON.parse(buffer.toString('utf8', 0, length))
        } catch (error) {
          if (error instanceof SyntaxError) continue // The CLI may still be writing this request.
          throw error
        } finally {
          if (fd !== undefined) fs.closeSync(fd)
        }
        const id = request?.requestId
        if (
          id !== match[2] ||
          (thread && thread !== match[1]) ||
          !str(request?.toolName) ||
          pending.has(id) ||
          queue.has(id)
        )
          throw Error('Invalid Cline approval request')
        seen.add(name)
        pending.set(id, path.join(dir, name.replace('.request.', '.decision.')))
        if (automatic.includes(request.toolName)) decide(id, { approved: true })
        else if (!queue.add(id, permission(request)))
          decide(id, { approved: false, reason: 'Too many requests are waiting for approval' })
      }
    } catch (error) {
      end(error.message)
    }
  }
  const timer = setInterval(poll, 100)
  function receive(packet) {
    if (done || !packet) return
    if (packet.parentAgentId || packet.event?.parentAgentId) return
    if (packet.sessionId != null && packet.sessionId !== thread) {
      if (thread) return end('Cline returned a different session.')
      if (typeof packet.sessionId !== 'string' || !validSession(packet.sessionId))
        return end('Invalid Cline session ID')
      thread = packet.sessionId
      emit({ sessionId: thread })
    }
    if (packet.type === 'run_result') {
      result = packet
      const count = (v) => (Number.isSafeInteger(v) && v >= 0 ? v : 0)
      emit({
        usage: {
          input_tokens: count(packet.usage?.inputTokens),
          output_tokens: count(packet.usage?.outputTokens),
          ...(Number.isFinite(packet.usage?.totalCost) && packet.usage.totalCost >= 0
            ? { cost: packet.usage.totalCost }
            : {}),
        },
      })
    } else if (packet.type === 'run_aborted') aborted = true
    else if (packet.type === 'rag_error')
      emit({
        activity: str(packet.message) || 'Workspace RAG is unavailable.',
      })
    else if (packet.type === 'agent_event') {
      const e = packet.event
      if (e?.type === 'content_start' && e.contentType === 'text' && str(e.text)) {
        answer += e.text
        emit({ delta: e.text })
      } else if (e?.type === 'content_start' && e.contentType === 'tool') {
        if (!str(e.toolCallId) || e.toolCallId.length > 256 || !str(e.toolName)) return
        const input = e.input
        const detail =
          e.toolName === 'execute_command'
            ? str(input?.command)
            : ['write_to_file', 'replace_in_file', 'apply_diff', 'insert_content'].includes(
                  e.toolName,
                )
              ? str(input?.path)
              : e.toolName === 'search_files'
                ? str(input?.regex) + ' in ' + str(input?.path)
                : JSON.stringify(input ?? {})
        const work = {
          id: e.toolCallId,
          title: e.toolName,
          detail: detail.slice(0, 16384),
          running: true,
          kind: readers.includes(e.toolName)
            ? 'read'
            : e.toolName === 'execute_command'
              ? 'command'
              : 'tool call',
        }
        tools.set(work.id, work)
        emit({ work })
      } else if (e?.type === 'content_end' && e.contentType === 'tool' && tools.has(e.toolCallId)) {
        emit({ work: { ...tools.get(e.toolCallId), running: false } })
        tools.delete(e.toolCallId)
      } else if (e?.type === 'error') emit({ activity: str(e.error) || 'A Cline request failed.' })
    }
  }
  return {
    receive,
    dispose,
    answer: queue.answer,
    refreshPermissions: queue.refreshPermissions,
    interrupt() {
      for (const id of pending.keys()) decide(id, { approved: false, reason: 'Cancelled' })
      dispose()
      kill(child)
    },
    exited(code, signal, stderr) {
      if (done) return finish('Stopped')
      const error = aborted
        ? 'Cline run stopped'
        : result?.finishReason !== 'completed'
          ? str(result?.text) ||
            stripVTControlCharacters(str(stderr)).trim() ||
            str(result?.finishReason) ||
            'Cline ended without a result.'
          : code !== 0 || signal
            ? 'Cline exited unsuccessfully.'
            : null
      if (!error) {
        if (!thread)
          return end('Cline did not identify a resumable session. Check the CLI version.')
        const text = str(result.text) || answer
        if (text) emit({ text })
      }
      end(error)
    },
  }
}

module.exports = { cline, launch, directProgram, killTree, permission, validSession }
