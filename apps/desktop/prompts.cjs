// SPDX-License-Identifier: GPL-3.0-or-later
// Provider IDs, the original tool input and possible RPC replies stay in
// the main process. Each decision is valid only once, on its own tab.
const { randomUUID } = require('node:crypto')
const { receipt } = require('./receipts.cjs')
function questions(provider, list, input) {
  if (!Array.isArray(list) || !list.length || list.length > 12) return
  const claude = provider === 'claude'
  const ids = list.map((q) => (claude ? q?.question : q?.id))
  if (ids.some((id) => typeof id !== 'string' || !id.trim()) || new Set(ids).size !== list.length)
    return
  const rows = []
  for (const q of list) {
    if (typeof q.question !== 'string' || !q.question.trim() || q.question.length > 4096) return
    const choices = q.options ?? []
    if (!Array.isArray(choices) || choices.length > 64) return
    const options = choices.map((o) => ({ label: o?.label, description: o?.description ?? '' }))
    if (options.some((o) => typeof o.label !== 'string' || typeof o.description !== 'string'))
      return
    rows.push({
      title: q.question,
      secret: q.isSecret === true,
      multiple: claude && q.multiSelect === true,
      options,
    })
  }
  const answer = (values) => {
    if (
      !Array.isArray(values) ||
      values.length !== ids.length ||
      ids.some(
        (_, i) => typeof values[i] !== 'string' || !values[i].trim() || values[i].length > 16384,
      )
    )
      throw Error('Answer every question before sending.')
    const answers = Object.fromEntries(
      ids.map((id, i) => [id, claude ? values[i] : { answers: [values[i]] }]),
    )
    return claude ? { behavior: 'allow', updatedInput: { ...input, answers } } : { answers }
  }
  const choices = [['Answer', answer]]
  if (claude)
    choices.push(['Skip', { behavior: 'deny', message: 'The user skipped the questions.' }])
  return {
    title: claude ? 'Question from Claude' : 'Question from Codex',
    questions: rows,
    choices,
  }
}
function promptQueue(name, emit, send, autoAllow = () => false) {
  const queue = []
  // Only provider-marked, single-use replies qualify. Never infer a grant from a label.
  const sent = new Set()
  function tryOnce(id, once, view, choices) {
    if (!once || sent.size >= 1024 || sent.has(id) || !autoAllow()) return false
    sent.add(id)
    send(id, once)
    const label = choices.find(([, reply]) => reply === once)?.[0] || 'Allow once'
    emit({
      name,
      activity: view.title + ' · Automatically allowed once',
      receipt: receipt(view, label, undefined, true),
    })
    return true
  }
  const show = () => emit({ approval: queue[0]?.view || null, name })
  return {
    get size() {
      return queue.length
    },
    // The last choice refuses a prompt. Codex questions have none, so they get no answers.
    decline() {
      while (queue.length) {
        const [{ id, view, choices }] = queue
        const [label, reply] = choices.at(-1)
        if (typeof reply !== 'function') this.answer(view.key, label)
        else {
          send(id, { answers: {} })
          this.remove(id)
        }
      }
    },
    has: (id) => sent.has(id) || queue.some((q) => q.id === id),
    refreshPermissions() {
      const head = queue[0]
      for (const q of [...queue]) {
        if (tryOnce(q.id, q.once, q.view, q.choices)) queue.splice(queue.indexOf(q), 1)
      }
      if (queue[0] !== head) show()
    },
    // Returns false when full. The caller must refuse that request itself, so
    // the turn and the approvals already waiting survive.
    add(id, prompt) {
      const { choices, once, ...fields } = prompt
      // Clip the preview only; provider replies retain the complete original input.
      if (fields.detail?.length > 32768)
        fields.detail = fields.detail.slice(0, 32768) + '\n… (truncated)'
      if (tryOnce(id, once, fields, choices)) return true
      if (queue.length >= 128) {
        emit({ name, receipt: receipt(fields, 'Refused · too many requests waiting') })
        return false
      }
      queue.push({
        id,
        once,
        choices,
        view: { ...fields, key: randomUUID(), labels: choices.map((c) => c[0]) },
      })
      if (queue.length === 1) show()
      return true
    },
    remove(id) {
      const i = queue.findIndex((q) => q.id === id)
      if (i === -1) return
      const [removed] = queue.splice(i, 1)
      emit({ name, receipt: receipt(removed.view) })
      if (!i) show()
    },
    clear() {
      for (const q of queue.splice(0)) emit({ name, receipt: receipt(q.view) })
      sent.clear()
    },
    answer(key, label, answers) {
      const head = queue[0]
      const choice = head?.choices.find(([name]) => name === label)
      if (!choice || head.view.key !== key) throw Error('This approval is no longer available')
      const result = typeof choice[1] === 'function' ? choice[1](answers) : choice[1]
      send(head.id, result)
      queue.shift()
      emit({ name, receipt: receipt(head.view, label, label === 'Answer' ? answers : undefined) })
      show()
    },
  }
}
module.exports = { promptQueue, questions }
