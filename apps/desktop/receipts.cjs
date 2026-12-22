// SPDX-License-Identifier: GPL-3.0-or-later
// Only copy display fields. A receipt must never carry an approval key,
// provider reply, permission rules or a secret answer. The request itself is
// shown while the chat is open, but savedReceipt leaves it out of history.
const text = (s, max) =>
  typeof s !== 'string' ? '' : s.length <= max ? s : s.slice(0, max - 1) + '…'
function receipt(view, label = 'Request closed', answers, automatic = false) {
  const questions = Array.isArray(view.questions) ? view.questions.slice(0, 12) : []
  const result = {
    title: text(view.title, 512),
    label:
      text(label, 512) + (automatic ? ' · Allowed automatically by an experimental option' : ''),
  }
  // The title says enough about a plan, which can be a whole document.
  if (view.detail && !view.markdown) {
    result.detail = text(view.request || view.detail, 4096)
    if (view.diff) result.diff = true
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
const savedReceipt = ({ detail, diff, ...entry }) => entry
function appendReceipt(target, entry) {
  // Bound both the number of cards and the total text on a single turn. Each
  // request has its own limit, so that long ones do not push out older cards.
  const recent = [entry]
  let left = 32768 - JSON.stringify(savedReceipt(entry)).length
  for (let i = (target.receipts?.length || 0) - 1; i >= 0 && recent.length < 32; i--) {
    const old = target.receipts[i]
    left -= JSON.stringify(savedReceipt(old)).length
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
    has(entry.detail) ||
    entry.questions?.some((q) => has(q.title) || has(q.answer))
  )
}
module.exports = { receipt, savedReceipt, appendReceipt, matchesReceipt }
