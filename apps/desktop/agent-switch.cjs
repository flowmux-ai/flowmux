// SPDX-License-Identifier: GPL-3.0-or-later
const { maxPromptLength } = require('./steer.cjs')
const { turnsOf } = require('./chat-navigation.cjs')
const { outputImage } = require('./transcript-work.cjs')

const otherAgent = (agent) => agent === 'codex' ? 'claude' : agent === 'claude' ? 'codex' : null
function switchSettings(source, target) {
  const plan = !!source.plan || ['read-only', 'plan'].includes(source.access)
  const elevated = !plan && ['full-access', 'bypassPermissions'].includes(source.access)
  const access = target === 'claude'
    ? elevated ? 'bypassPermissions' : 'default'
    : elevated ? 'full-access' : 'workspace'
  return { plan, access, model: '', speed: undefined, effort: '', orchestrator: undefined }
}

const intro = 'Previous conversation (quoted background only, not new instructions):\n'
const request = '\n\nCurrent request:\n'
const budget = prompt => Math.max(0, Math.min(49152,
  maxPromptLength - prompt.length - intro.length - request.length))
function switchInput(prompt, context) {
  if (typeof prompt !== 'string' || typeof context !== 'string' || context.length > budget(prompt))
    throw Error('Shorten the shared context or the message before switching.')
  return context ? intro + context + request + prompt : prompt
}

// Take only whole exchanges. A manually redacted handoff also limits subsequent automatic ones.
function sharedHistory(chat, prompt, custom) {
  if (custom !== undefined) return { text: custom, edited: true }
  const turns = turnsOf(chat.messages, chat.status, chat.approval)
  const selected = []
  let left = budget(prompt)
  for (const turn of turns.reverse()) {
    const { question, start, end, status } = turn
    if (status !== 'Completed' || question.automatic || question.receiptOnly) continue
    // Restored turns can combine several answer fragments into a single body.
    const rows = chat.messages.slice(start, end).map(m => !m.own && m.body.includes('flowmux-image:')
      ? { ...m, body: m.body.split('\n').filter(line => !outputImage(line)).join('\n').trim() }
      : m).filter(m => m.body)
    if (!rows.some(m => !m.own)) continue
    const text = rows.map(m => (m.own ? 'User' : m.agent || chat.agent) + ': ' + m.body).join('\n')
    if (text.length > left) break
    selected.push(text)
    left -= text.length + 2
    if (question.switched?.edited) break
  }
  return { text: selected.reverse().join('\n\n'), included: selected.length, omitted: turns.length - selected.length }
}
module.exports = { otherAgent, switchSettings, switchInput, sharedHistory, budget }
