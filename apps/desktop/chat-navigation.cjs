// SPDX-License-Identifier: GPL-3.0-or-later
// See ui/chat_pane/transcript.rs. Indices count turns, not answer fragments or steers.
const PAGE = 24
const LIMIT = 30
function railIndices(count, active, focused) {
  if (count <= LIMIT) return Array.from({ length: count }, (_, i) => i)
  const indices = Array.from({ length: LIMIT }, (_, i) =>
    Math.floor((i * (count - 1)) / (LIMIT - 1)),
  )
  for (const wanted of [active, focused]) {
    if (!Number.isInteger(wanted) || wanted < 0 || wanted >= count || indices.includes(wanted))
      continue
    let nearest,
      distance = Infinity
    for (let i = 1; i < LIMIT - 1; i++) {
      if (indices[i] === active || indices[i] === focused) continue
      const delta = Math.abs(wanted - indices[i])
      if (delta < distance) {
        distance = delta
        nearest = i
      }
    }
    indices[nearest] = wanted
  }
  return indices.sort((a, b) => a - b)
}
function turnsOf(messages, status, approval) {
  const turns = []
  for (const [i, m] of messages.entries()) {
    if (m.own && !m.steered) {
      turns.push({ start: i, end: i + 1, question: m, status: 'Completed' })
    }
    const turn = turns.at(-1)
    if (!turn) continue
    turn.end = i + 1
    const elapsed = m.stats?.elapsed ?? m.outcomeSeconds
    if (Number.isSafeInteger(elapsed) && elapsed >= 0) turn.elapsed = elapsed
    if (m.outcome) turn.status = m.outcome
    else if (m.error) turn.status = 'Failed'
  }
  const last = turns.at(-1)
  if (last && (approval || status === 'working')) {
    last.pending = !!approval
    last.status = approval
      ? approval.questions?.length
        ? 'Waiting for answer'
        : 'Waiting for approval'
      : 'Working'
  }
  return turns
}
function promptText(turn) {
  const { body, files } = turn.question
  return files?.length && !body.trim() ? 'Image' : body
}
function excerpt(turn, limit) {
  // Bound work for long pasted prompts and preserve Unicode code points.
  const words = promptText(turn)
    .trimStart()
    .slice(0, limit * 4)
    .replace(/\s+/g, ' ')
    .trimEnd()
  return Array.from(words).slice(0, limit).join('')
}
function firstLine(turn) {
  return Array.from(promptText(turn).trimStart().slice(0, 320).split(/\r?\n/, 1)[0].trimEnd())
    .slice(0, 160)
    .join('')
}
function failed(turn) {
  return ['Failed', 'Disconnected', 'Not sent'].includes(turn.status)
}
// Match AdwClamp's cubic easing from the 400sp threshold to the GTK maximum.
function clampWidth(width) {
  if (width <= 400) return width
  const range = 1092 - 400
  const t = Math.min(1, (width - 400) / (3 * range))
  return Math.ceil(1092 - range * (1 - t) ** 3)
}
module.exports = { PAGE, railIndices, turnsOf, excerpt, firstLine, failed, clampWidth }
