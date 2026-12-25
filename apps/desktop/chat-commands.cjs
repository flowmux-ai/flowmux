// SPDX-License-Identifier: GPL-3.0-or-later
// Shared by the provider adapters and the chat composer. Flowmux owns
// these names even when a provider advertises a command with the same name.
const local = [
  { name: 'clear', description: 'Start a new conversation in this tab', hint: '' },
  ...['side', 'btw'].map((name) => ({
    name,
    description: 'Ask in a copy of this conversation, in a new tab',
    hint: 'question',
  })),
]
const builtins = require('./dist/codex-commands.json')
const valid = /^[\p{L}\p{N}_.:-]+$/u
function catalog(commands) {
  if (!Array.isArray(commands)) return []
  const names = new Set(local.map((c) => c.name))
  const list = []
  for (const entry of commands.slice(0, 400)) {
    const name = entry?.name
    if (typeof name !== 'string' || name.length > 128 || !valid.test(name) || names.has(name))
      continue
    names.add(name)
    list.push({
      name,
      description: String(entry.description || '').slice(0, 512),
      hint: String(entry.argumentHint || '').slice(0, 128),
      skill: entry.builtin !== true,
    })
  }
  return list
}
// Only Claude and Codex conversations can be copied for a side question, as in GTK.
const sides = (agent) => !agent || agent === 'claude' || agent === 'codex'
function menu(draft, commands = [], provider, agent, loading) {
  if (!draft.startsWith('/')) return
  const name = draft.slice(1).trimEnd()
  if (name && !valid.test(name)) return
  const all = [
    ...(provider === 'Codex' ? builtins.map((c) => ({ ...c, owner: provider })) : []),
    ...commands.map((c) => ({ ...c, owner: c.skill ? 'Skill' : provider })),
    ...local
      .filter((c) => c.name === 'clear' || sides(agent))
      .map((c) => ({ ...c, owner: 'Flowmux' })),
  ]
  if (draft.endsWith(' ') || /\s$/u.test(draft)) {
    const entry = all.find((c) => c.name === name)
    if (entry?.hint) return { title: '/' + name + ' ' + entry.hint, entries: [] }
    return
  }
  const needle = name.toLowerCase()
  const rank = (c) =>
    c.name.toLowerCase() === needle ? 0 : c.name.toLowerCase().startsWith(needle) ? 1 : 2
  const entries = all
    .filter((c) => c.name.toLowerCase().includes(needle))
    .sort((a, b) => rank(a) - rank(b))
  if (!entries.length)
    return { title: loading ? 'Loading commands…' : 'No matching command', keys: 'Send as a message', entries }
  return {
    title: (entries.every((c) => c.owner === 'Flowmux') ? 'Flowmux' : provider) + ' commands',
    entries,
    needle,
  }
}
function sideQuestion(text, agent) {
  if (!sides(agent)) return null
  const match = /^\/(?:side|btw)(?:\s+([\s\S]*))?$/u.exec(text)
  return match ? (match[1] || '').trim() : null
}
module.exports = { catalog, menu, sideQuestion, builtins }
