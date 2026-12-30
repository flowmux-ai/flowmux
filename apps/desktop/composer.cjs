// SPDX-License-Identifier: GPL-3.0-or-later
// UTF-16 offsets match textarea.selectionStart. Keep the original out of the
// label: two identical previews can stand for completely different messages.
function fold(text) {
  const first = text.trimStart().split(/\r?\n/, 1)[0]
  const chars = new Intl.Segmenter(undefined, { granularity: 'grapheme' }).segment(first)
  let label = '',
    count = 0
  for (const { segment } of chars) {
    if (count++ === 32) break
    label += segment
  }
  return '⟦' + (label || 'Pasted text') + ' …⟧'
}
function range(c, start, end) {
  for (const f of c.folds || []) {
    if (start > f.start && start < f.end) start = f.start
    if (end > f.start && end < f.end) end = f.end
  }
  return [start, end]
}
function expand(c, start = 0, end = c.draft.length) {
  ;[start, end] = range(c, start, end)
  let text = '',
    at = start
  for (const f of c.folds || []) {
    if (f.start < start || f.end > end) continue
    text += c.draft.slice(at, f.start) + f.text
    at = f.end
  }
  return text + c.draft.slice(at, end)
}
function replace(c, start, end, value, paste = false) {
  ;[start, end] = range(c, start, end)
  const insert = paste ? fold(value) : value
  const delta = insert.length - (end - start)
  const folds = (c.folds || []).filter((f) => f.end <= start)
  if (paste) folds.push({ start, end: start + insert.length, text: value })
  for (const f of c.folds || [])
    if (f.start >= end) folds.push({ ...f, start: f.start + delta, end: f.end + delta })
  return {
    draft: c.draft.slice(0, start) + insert + c.draft.slice(end),
    folds,
    caret: start + insert.length,
  }
}
function quote(c, caret, text) {
  // A folded paste is a single item. Inserting inside its preview must
  // not replace the original text or split the preview.
  const [, at] = range(c, caret, caret)
  const lines = text
    .trimEnd()
    .split(/\r\n?|\n/)
    .map((line) => '> ' + line + '\n')
  const prefix = at && c.draft[at - 1] !== '\n' ? '\n' : ''
  return replace(c, at, at, prefix + lines.join('') + '\n')
}
function change(c, draft, caret) {
  if (!c.folds?.length || c.draft === draft) return { draft, folds: c.folds, caret }
  // Anchor the edit at the new caret to disambiguate repeated labels.
  let start = 0,
    end = c.draft.length,
    last = draft.length
  while (last > caret && end && c.draft[end - 1] === draft[last - 1]) {
    end--
    last--
  }
  while (start < end && start < last && c.draft[start] === draft[start]) start++
  return replace(c, start, end, draft.slice(start, last))
}

function peers(chats, self, terminals = {}) {
  return chats
    .filter(({ t }) => t.id !== self)
    .map(({ t, w }) => ({
      id: t.id,
      agent: t.kind.agent,
      terminal: terminals[t.id],
      name: (terminals[t.id]?.agent || t.kind.agent) + '-' + t.id.slice(0, 8),
      label: w.name + ' / ' + t.title,
    }))
}
// One addressed message fans out. Separate addressed lines in Team workspaces
// assign different tasks. Never resolve an old address by tab order or title.
const agentNames = ['codex', 'claude', 'gemini', 'opencode', 'agy', 'antigravity', 'cline']
function assignments(text, targets, team) {
  const agents = agentNames.join('|')
  const address = new RegExp(`(?:^|\\s)@((?:${agents})-[0-9a-f]{8})(?=$|[\\s,.:!?])`, 'g')
  const lines = text.trim().split(new RegExp(`\\n(?=@(?:${agents})-[0-9a-f]{8}\\s)`))
  const tasks = new Map()
  for (const body of team && lines.every((line) => line.startsWith('@')) ? lines : [text]) {
    for (const name of new Set(Array.from(body.matchAll(address), (m) => m[1]))) {
      const found = targets.filter((p) => p.name === name)
      if (found.length !== 1) throw Error('Check the recipient @' + name + ' before sending.')
      const target = found[0]
      tasks.set(target, [tasks.get(target), body].filter(Boolean).join('\n'))
    }
  }
  return tasks
}
// Match GTK retry: send just the user's original prompt and accepted steers.
// A clipped history can begin in the middle of a turn. Never retry its suffix.
function retryMessage(rows, end) {
  let start = end
  while (start >= 0 && (!rows[start].own || rows[start].steered)) start--
  if (start < 0 || rows[start].automatic) return
  const inputs = rows.slice(start, end + 1).filter((m) => m.own && !m.automatic)
  const prompt = inputs
    .map((m) => m.body.trim())
    .filter(Boolean)
    .join('\n\n')
  const files = inputs.flatMap((m) => m.files || [])
  if (prompt || files.length) return { prompt, files }
}
module.exports = { expand, replace, quote, change, peers, assignments, retryMessage }
