// SPDX-License-Identifier: GPL-3.0-or-later
// Only forward display fields. Never persist tool arguments, attachments or replies.
const str = (value) => (typeof value === 'string' ? value : '')
const valid = (id) => str(id).length > 0 && id.length <= 256
const clip = (s) => (s.length <= 16384 ? s : s.slice(0, 8190) + '\n…\n' + s.slice(-8190))
const label = (value) => str(value).trim().split('\n', 1)[0].slice(0, 150)
function content(value) {
  if (!Array.isArray(value)) return clip(str(value))
  return clip(
    value
      .filter((block) => ['text', 'inputText'].includes(block?.type))
      .map((block) => str(block.text))
      .join('\n'),
  )
}
function codexWork(item, running) {
  if (!valid(item?.id)) return
  const failed =
    ['failed', 'declined', 'cancelled', 'canceled'].includes(item.status) ||
    (Number.isInteger(item.exitCode) && item.exitCode !== 0) ||
    item.success === false ||
    item.result?.isError === true
  let kind = 'tool call',
    title,
    detail
  switch (item.type) {
    case 'reasoning':
      kind = 'summary'
      title = 'Reasoning'
      // Only the provider's display summary belongs in the transcript.
      detail = Array.isArray(item.summary) ? item.summary.map(str).join('\n') : ''
      break
    case 'commandExecution': {
      const read =
        Array.isArray(item.commandActions) &&
        item.commandActions.length &&
        item.commandActions.every((a) => ['read', 'listFiles', 'search'].includes(a?.type))
      kind = read ? 'read' : 'command'
      title = (read ? 'Read' : 'Command') + ' · ' + label(item.command)
      detail = [
        str(item.cwd),
        str(item.command),
        str(item.aggregatedOutput),
        Number.isInteger(item.exitCode) ? 'Exit code ' + item.exitCode : '',
      ]
        .filter(Boolean)
        .join('\n')
      break
    }
    case 'fileChange':
      kind = 'file change'
      title = 'File changes'
      detail = Array.isArray(item.changes)
        ? item.changes
            .slice(0, 100)
            .map((c) => [str(c?.path), str(c?.diff)].filter(Boolean).join('\n'))
            .join('\n\n')
        : ''
      break
    case 'webSearch':
      title = 'Web search'
      detail = str(item.query)
      break
    case 'dynamicToolCall':
    case 'mcpToolCall':
      title = 'Tool · ' + label(item.tool)
      detail =
        content(item.result?.content ?? item.contentItems ?? item.result) ||
        str(item.error?.message)
      break
    case 'collabAgentToolCall': {
      kind = 'agent'
      const action =
        item.tool === 'spawnAgent'
          ? label(item.prompt)
          : item.tool === 'wait'
            ? 'Wait'
            : item.tool === 'closeAgent'
              ? 'Close'
              : label(item.tool)
      title = action ? 'Agent · ' + action : 'Agent'
      detail = [
        str(item.prompt),
        ...Object.entries(item.agentsStates || {}).map(
          ([id, state]) => id + ' · ' + str(state?.status) + '\n' + str(state?.message),
        ),
      ]
        .filter(Boolean)
        .join('\n\n')
      break
    }
    default:
      return
  }
  const row = { id: item.id, kind, title, detail: clip(detail.trim()), running, failed }
  if (kind === 'file change' && Array.isArray(item.changes))
    row.file = item.changes.slice(0, 3).map(c => label(c?.path)).filter(Boolean).join(', ')
  if (kind === 'file change' && Array.isArray(item.changes) && !running && !failed) {
    // Undo stops at 1 MiB per turn. Past that, list the file without its diff.
    let room = 1024 * 1024
    row.changes = item.changes.slice(0, 100).filter(c => str(c?.path) && str(c.diff))
      .map(c => ({ path: c.path, diff: (room -= c.diff.length) < 0 ? '' : c.diff }))
  }
  return row
}
// Batch output per command and cancel pending updates on completion or stop.
function commandStream(items, emit) {
  const pending = new Set()
  let timer
  function flush() {
    timer = undefined
    for (const id of pending) {
      const work = codexWork(items.get(id), true)
      if (work) emit({ work })
    }
    pending.clear()
  }
  return {
    append(id, delta) {
      const item = items.get(id)
      if (item?.type !== 'commandExecution' || !str(delta) || !valid(id)) return
      item.aggregatedOutput = clip(str(item.aggregatedOutput) + delta)
      pending.add(id)
      timer ??= setTimeout(flush, 250)
    },
    summary(id, delta, index) {
      const item = items.get(id)
      if (item?.type !== 'reasoning' || !str(delta)) return
      const separate = item.summaryIndex != null && item.summaryIndex !== index
      item.summaryIndex = index
      item.summary = [clip(str(item.summary?.[0]) + (separate ? '\n' : '') + delta)]
      pending.add(id)
      timer ??= setTimeout(flush, 250)
    },
    finish(item) {
      pending.delete(item.id)
      const start = items.get(item.id)
      if (!start) return codexWork(item, false)
      return codexWork(
        {
          ...start,
          ...item,
          summary: item.summary?.length ? item.summary : start.summary,
          aggregatedOutput: item.aggregatedOutput ?? start.aggregatedOutput,
        },
        false,
      )
    },
    dispose() {
      clearTimeout(timer)
      pending.clear()
    },
  }
}
function claudeWork(type, part, parent) {
  if (type === 'user' && part?.type === 'tool_result' && valid(part.tool_use_id))
    return {
      id: part.tool_use_id,
      running: false,
      failed: !!part.is_error,
      output: content(part.content),
    }
  if (type !== 'assistant' || part?.type !== 'tool_use' || !valid(part.id)) return
  const { name, input } = part
  if (['AskUserQuestion', 'ExitPlanMode'].includes(name)) return
  const agent = ['Task', 'Agent'].includes(name)
  const kind = agent
    ? 'agent'
    : ['Read', 'Glob', 'Grep'].includes(name)
      ? 'read'
      : ['Write', 'Edit', 'MultiEdit'].includes(name)
        ? 'file change'
        : 'tool call'
  const title = agent
    ? 'Agent · ' + label(input?.description)
    : name === 'Monitor' && input?.description
      ? 'Monitor · ' + label(input.description)
      : 'Tool · ' + label(name)
  const detail = agent
    ? [str(input?.subagent_type), str(input?.prompt)]
    : [
        str(input?.file_path),
        str(input?.command),
        str(input?.path),
        str(input?.pattern),
        str(input?.query),
      ]
  if (name === 'Edit' || name === 'MultiEdit') {
    const edits = Array.isArray(input?.edits) ? input.edits.slice(0, 100) : [input]
    for (const edit of edits) {
      for (const [prefix, text] of [['- ', str(edit?.old_string)], ['+ ', str(edit?.new_string)]]) {
        if (text) detail.push(prefix + text.replace(/\r?\n$/, '').replaceAll('\n', '\n' + prefix))
      }
    }
  }
  if (name === 'Write') detail.push(str(input?.content))
  return {
    ...(name === 'Edit' && str(input?.file_path) && str(input?.old_string) && str(input?.new_string)
      ? { changes: [{ path: input.file_path, diff: '@@ within lines\n-' +
          input.old_string.replaceAll('\n', '\n-') + '\n+' + input.new_string.replaceAll('\n', '\n+') }] }
      : {}),
    id: part.id,
    ...(input?.file_path ? { file: label(input.file_path) } : {}),
    parent: valid(parent) ? parent : undefined,
    kind,
    title,
    detail: clip(detail.filter(Boolean).join('\n')),
    running: true,
    failed: false,
  }
}
module.exports = { codexWork, commandStream, claudeWork }
