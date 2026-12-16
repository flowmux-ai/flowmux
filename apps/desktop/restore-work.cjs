// SPDX-License-Identifier: GPL-3.0-or-later
// Read only an existing CLI transcript. No CLI launch, directory from the
// renderer, or second copy of a command's output in the desktop profile.
const fs = require('node:fs/promises')
const path = require('node:path')
const { fileURLToPath } = require('node:url')
const { uuid } = require('./fork.cjs')
const { codexWork, claudeWork } = require('./work.cjs')
const { updateWork, finishWork } = require('./transcript-work.cjs')
const maxBytes = 2 * 1024 * 1024

async function locate(session, env) {
  const { sessionId: id, provider, dirs } = session
  const home = env.HOME || require('node:os').homedir()
  if (provider === 'claude') {
    const root = path.join(env.CLAUDE_CONFIG_DIR || path.join(home, '.claude'), 'projects')
    for (const dir of dirs) {
      const project = path.join(root, dir.replace(/[^a-zA-Z0-9]/g, '-'))
      const stat = await fs.lstat(project).catch(() => null)
      if (!stat?.isDirectory()) continue
      const file = path.join(project, id + '.jsonl')
      if ((await fs.lstat(file).catch(() => null))?.isFile()) return file
    }
    return
  }
  const root = path.join(env.CODEX_HOME || path.join(home, '.codex'), 'sessions')
  // New Codex rollouts use UUIDv7 timestamps. Try local and UTC dates first.
  const date = new Date(parseInt(id.slice(0, 13).replace('-', ''), 16))
  const priority =
    id[14] === '7'
      ? [
          date.toISOString().slice(0, 10),
          new Date(+date - date.getTimezoneOffset() * 60000).toISOString().slice(0, 10),
        ]
      : []
  let directories = 0
  async function scan(dir, depth) {
    if (++directories > 2048) return
    const entries = await fs.readdir(dir, { withFileTypes: true })
    for (const entry of entries) {
      if (
        entry.isFile() &&
        (entry.name === id + '.jsonl' || entry.name.endsWith('-' + id + '.jsonl'))
      )
        return path.join(dir, entry.name)
    }
    if (depth === 3) return
    const parts = priority.map((key) => key.split('-')[depth])
    const folders = entries.filter((e) => e.isDirectory() && /^\d{2,4}$/.test(e.name))
    folders.sort(
      (a, b) =>
        Number(parts.includes(b.name)) - Number(parts.includes(a.name)) ||
        b.name.localeCompare(a.name),
    )
    for (const folder of folders) {
      const file = await scan(path.join(dir, folder.name), depth + 1)
      if (file) return file
    }
  }
  return scan(root, 0)
}

function parse(line) {
  try {
    return JSON.parse(line)
  } catch {
    return null
  }
}
function sameDir(stored, dirs) {
  return (
    typeof stored === 'string' &&
    path.isAbsolute(stored) &&
    dirs.some((dir) => path.relative(stored, dir) === '')
  )
}
async function readRecords(file, session) {
  if (!file || !(await fs.lstat(file)).isFile()) return []
  const handle = await fs.open(file, fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW || 0))
  try {
    const { size } = await handle.stat()
    const block = async (start, length) => {
      const buf = Buffer.allocUnsafe(length)
      const { bytesRead } = await handle.read(buf, 0, length, start)
      return buf.toString('utf8', 0, bytesRead).split('\n')
    }
    const start = Math.max(0, size - maxBytes)
    const tail = await block(start, size - start)
    if (start) tail.shift()
    if (session.provider === 'codex') {
      const head = start ? await block(0, 256 * 1024) : tail
      const meta = parse(head[0])
      const p = meta?.payload
      if (
        meta?.type !== 'session_meta' ||
        p?.id !== session.sessionId ||
        !sameDir(p.cwd, session.dirs) ||
        typeof p.source === 'object' ||
        p.thread_source === 'subagent' ||
        typeof p.thread_source === 'object'
      )
        return []
    }
    return tail
  } finally {
    await handle.close()
  }
}
function command(item) {
  if (!Array.isArray(item.command)) return item.command
  return item.command
    .filter((arg) => typeof arg === 'string')
    .map((arg) => (/\s/.test(arg) ? JSON.stringify(arg) : arg))
    .join(' ')
}
function codexItem(item) {
  if (!item || typeof item.type !== 'string') return
  const type = item.type[0]?.toLowerCase() + item.type.slice(1)
  let cwd = item.cwd
  if (typeof cwd === 'string' && cwd.startsWith('file:')) {
    try {
      cwd = fileURLToPath(cwd)
    } catch {
      cwd = ''
    }
  }
  return codexWork(
    {
      ...item,
      type,
      cwd,
      command: command(item),
      exitCode: item.exit_code ?? item.exitCode,
      aggregatedOutput: item.aggregated_output ?? item.aggregatedOutput,
      commandActions: item.parsed_cmd ?? item.commandActions,
      agentsStates: item.agents_states ?? item.agentsStates,
    },
    false,
  )
}
function restoreCodex(lines, session, allowed) {
  const turns = new Map()
  const outputs = new Map()
  const completed = new Set()
  let left = 128
  for (let i = lines.length - 1; i >= 0 && left; i--) {
    if (!lines[i].includes('item_completed') && !lines[i].includes('function_call')) continue
    const event = parse(lines[i])
    const p = event?.payload
    // Some CLI versions keep command output in a separate response item.
    // Only attach it to an observed command of the exact turn and call.
    if (event?.type === 'response_item' && p?.type === 'function_call_output') {
      const turn = p.internal_chat_message_metadata_passthrough?.turn_id
      if (allowed.has(turn) && typeof p.call_id === 'string' && typeof p.output === 'string')
        outputs.set(turn + ':' + p.call_id, p.output)
      continue
    }
    let turn, item
    if (
      event?.type === 'response_item' &&
      p?.type === 'function_call' &&
      p.name === 'exec_command'
    ) {
      // Newer Codex rollouts may omit CommandExecution. Require a matching
      // output in this exact turn, and prefer a native completion if present.
      turn = p.internal_chat_message_metadata_passthrough?.turn_id
      if (!allowed.has(turn) || typeof p.call_id !== 'string') continue
      const key = turn + ':' + p.call_id
      if (completed.has(key) || !outputs.has(key)) continue
      const cmd = typeof p.arguments === 'string' && parse(p.arguments)?.cmd
      if (typeof cmd !== 'string' || !cmd) continue
      item = { type: 'CommandExecution', id: p.call_id, command: cmd }
    } else {
      if (
        event?.type !== 'event_msg' ||
        p?.type !== 'item_completed' ||
        p.thread_id !== session.sessionId ||
        !allowed.has(p.turn_id)
      )
        continue
      turn = p.turn_id
      item = p.item
      if (item?.type === 'CommandExecution') completed.add(turn + ':' + item.id)
    }
    if (item?.type === 'CommandExecution' && !item.aggregated_output && !item.aggregatedOutput) {
      const body = outputs.get(turn + ':' + item.id)
      if (body) {
        const status = body.match(/^Process exited with code (-?\d+)\r?$/m)
        const bodyStart = body.match(/^Output:\r?\n/m)
        if (status && bodyStart && status.index < bodyStart.index) {
          item.exit_code ??= Number(status[1])
          item.aggregated_output = body.slice(bodyStart.index + bodyStart[0].length)
        } else item.aggregated_output = body
      }
    }
    const row = codexItem(item)
    if (!row) continue
    if (!turns.has(turn)) turns.set(turn, [])
    turns.get(turn).unshift(row)
    left--
  }
  return turns
}
function restoreClaude(lines, session, allowed) {
  // Follow parentUuid, not file order. A fork, a retry or an abandoned side
  // chain can be interleaved with the visible reply.
  const turns = new Map(),
    chain = new Map()
  for (const line of lines) {
    if (!line.includes('"uuid"')) continue
    const r = parse(line)
    if (
      !r ||
      r.isSidechain ||
      r.sessionId !== session.sessionId ||
      !uuid.test(r.uuid) ||
      !sameDir(r.cwd, session.dirs)
    )
      continue
    const content = r.message?.content
    const prompt =
      r.type === 'user' &&
      (typeof content === 'string' ||
        (Array.isArray(content) && content.some((part) => part?.type === 'text')))
    const updates = Array.isArray(content)
      ? content.map((part) => claudeWork(r.type, part, r.parent_tool_use_id)).filter(Boolean)
      : []
    chain.set(r.uuid, { parent: r.parentUuid, prompt, updates, assistant: r.type === 'assistant' })
  }
  let left = 256
  const seen = new Set()
  for (const checkpoint of [...allowed].reverse()) {
    if (!chain.get(checkpoint)?.assistant) continue
    const steps = []
    for (let id = checkpoint; id && !seen.has(id) && left > 0; ) {
      const entry = chain.get(id)
      if (!entry || entry.prompt || (id !== checkpoint && allowed.has(id))) break
      seen.add(id)
      steps.push(entry.updates.slice(-left))
      left -= entry.updates.length
      id = entry.parent
    }
    turns.set(checkpoint, steps.reverse().flat())
  }
  return turns
}
async function restoreWork(session, rows, env = process.env) {
  const { provider, sessionId, cwd } = session
  if (!['codex', 'claude'].includes(provider) || !uuid.test(sessionId) || !path.isAbsolute(cwd))
    return []
  const allowed = new Set(
    rows.filter((r) => r.own && !r.steered && uuid.test(r.checkpoint)).map((r) => r.checkpoint),
  )
  if (!allowed.size) return []
  // CLIs record the resolved cwd, e.g. /private/var for /var on macOS.
  const real = await fs.realpath(cwd).catch(() => cwd)
  session = { ...session, dirs: [...new Set([cwd, real])] }
  const lines = await readRecords(await locate(session, env), session)
  const turns = (provider === 'codex' ? restoreCodex : restoreClaude)(lines, session, allowed)
  const chat = { messages: [] }
  for (const checkpoint of allowed) {
    const steps = turns.get(checkpoint)
    if (!steps?.length) continue
    chat.messages.push({ checkpoint })
    for (const row of steps) updateWork(chat, row)
    finishWork(chat, 'done')
  }
  return chat.messages
    .filter((m) => m.work?.length)
    .map(({ checkpoint, work }) => ({ checkpoint, work }))
}
module.exports = { restoreWork }
