// SPDX-License-Identifier: GPL-3.0-or-later
const { catalog, builtins } = require('./chat-commands.cjs')

// Only the provider can supply a path. Menu entries leave the main process without it.
function skills(data) {
  const paths = new Map()
  const entries = []
  if (Array.isArray(data))
    for (const row of data) {
      if (!Array.isArray(row?.skills)) continue
      for (const skill of row.skills) {
        if (
          !skill ||
          skill.enabled === false ||
          typeof skill.path !== 'string' ||
          !skill.path ||
          paths.has(skill.name) ||
          builtins.some((c) => c.name === skill.name)
        )
          continue
        const [entry] = catalog([
          {
            name: skill.name,
            description: skill.shortDescription || skill.description,
            argumentHint: '[instructions]',
          },
        ])
        if (!entry) continue
        entries.push(entry)
        paths.set(entry.name, skill.path)
        if (entries.length >= 400 - builtins.length) return { paths, entries }
      }
    }
  return { paths, entries }
}
function command(threadId, input) {
  const match = /^\s*\/(\S+)(?:\s+([\s\S]*))?$/u.exec(input)
  if (!match) return
  const args = (match[2] || '').trim()
  switch (builtins.find((c) => c.name === match[1])?.run) {
    case 'Compact':
      return ['thread/compact/start', { threadId }]
    case 'Review':
      return [
        'review/start',
        {
          threadId,
          delivery: 'inline',
          target: args ? { type: 'custom', instructions: args } : { type: 'uncommittedChanges' },
        },
      ]
    case 'Goal': {
      if (!args) return ['thread/goal/get', { threadId }]
      const params = { threadId, origin: 'user' }
      if (args === 'clear') return ['thread/goal/clear', params]
      params.status = args === 'pause' ? 'paused' : 'active'
      if (args !== 'pause' && args !== 'resume') params.objective = args
      return ['thread/goal/set', params]
    }
  }
}
const objective = ({ objective: value }) => {
  const text = String(value || '')
  return text.length > 200 ? text.slice(0, 200) + '…' : text
}
function goalLine(goal, isNew) {
  if (!goal) return 'This conversation has no goal.'
  const labels = {
    active: 'Active',
    paused: 'Paused',
    blocked: 'Blocked',
    usageLimited: 'Stopped at the usage limit',
    budgetLimited: 'Stopped at its token budget',
    complete: 'Complete',
  }
  const parts = ['Goal', labels[goal.status] || goal.status]
  // The message that set the objective is right above this reply.
  if (!isNew) parts.push(objective(goal))
  if (Number.isSafeInteger(goal.tokensUsed) && goal.tokensUsed > 0)
    parts.push(goal.tokensUsed + ' tokens')
  const s = goal.timeUsedSeconds
  if (Number.isSafeInteger(s) && s > 0) parts.push(Math.floor(s / 60) + 'm ' + (s % 60) + 's')
  return parts.join(' · ')
}
module.exports = { skills, command, goalLine, objective }
