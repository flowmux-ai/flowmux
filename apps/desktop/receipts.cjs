// SPDX-License-Identifier: GPL-3.0-or-later
// Only copy display fields. A receipt must never carry an approval key,
// provider reply, permission rules, command arguments or a secret answer.
const text = (s, max) =>
  typeof s !== 'string' ? '' : s.length <= max ? s : s.slice(0, max - 1) + '…'
function receipt(view, label = 'Request closed', answers, automatic = false) {
  const questions = Array.isArray(view.questions) ? view.questions.slice(0, 12) : []
  const result = {
    title: text(view.title, 512),
    label:
      text(label, 512) + (automatic ? ' · Allowed automatically by an experimental option' : ''),
  }
  if (questions.length) {
    result.questions = questions.map((q, i) => {
      const row = { title: text(q?.title, 512) }
      if (Array.isArray(answers) && typeof answers[i] === 'string')
        row.answer = q?.secret ? '••••••' : text(answers[i], 2048)
      return row
    })
  }
  return result
}
function appendReceipt(target, entry) {
  // Bound both the number of cards and the total text on a single turn.
  const recent = [entry]
  let left = 32768 - JSON.stringify(entry).length
  for (let i = (target.receipts?.length || 0) - 1; i >= 0 && recent.length < 32; i--) {
    const old = target.receipts[i]
    left -= JSON.stringify(old).length
    if (left < 0) break
    recent.push(old)
  }
  target.receipts = recent.reverse()
}
function matchesReceipt(entry, query) {
  const has = (s) => s?.toLowerCase().includes(query)
  return (
    has(entry.title) ||
    has(entry.label) ||
    entry.questions?.some((q) => has(q.title) || has(q.answer))
  )
}
module.exports = { receipt, appendReceipt, matchesReceipt }
