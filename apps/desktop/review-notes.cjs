// SPDX-License-Identifier: GPL-3.0-or-later
// Review comments with diff line anchors, following GTK's review notes.
// ponytail: a note whose file diff changed needs Reattach; GTK also relocates
// moved code by content, add that if reattaching becomes routine.
function files(diff) {
  return diff
    .split(/^diff --git /m)
    .filter(Boolean)
    .map((text) => {
      const body = text.slice(text.indexOf('\n') + 1)
      let old = 0,
        neu = 0
      const rows = body.split('\n').map((line) => {
        const hunk = /^@@ -(\d+)(?:,\d+)? \+(\d+)/.exec(line)
        if (hunk) {
          old = +hunk[1]
          neu = +hunk[2]
          return { text: line }
        }
        if (!old && !neu) return { text: line }
        if (line[0] === '+') return { text: line, new: neu++ }
        if (line[0] === '-') return { text: line, old: old++ }
        if (line[0] === ' ') return { text: line, old: old++, new: neu++ }
        return { text: line }
      })
      return { name: text.split('\n', 1)[0].split(' b/').pop(), text: body, rows }
    })
}
// Cheap identity of one file's diff; a change asks for Reattach.
function fingerprint(text) {
  let h = 5381
  for (let i = 0; i < text.length; i++) h = (h * 33 + text.charCodeAt(i)) | 0
  return text.length + ':' + (h >>> 0).toString(16)
}
function anchor(file, range) {
  if (!range) return { location: 'Whole file', excerpt: '', range: null }
  const rows = file.rows.slice(range[0], range[1] + 1)
  const parts = []
  for (const side of ['old', 'new']) {
    const n = rows.map((r) => r[side]).filter((x) => x !== undefined)
    if (n.length) parts.push(side + ' lines ' + n[0] + '–' + n.at(-1))
  }
  if (!parts.length) throw Error('Select code lines, or add a whole-file comment.')
  return {
    location: parts.join(', '),
    excerpt: rows.map((r) => r.text + '\n').join(''),
    range,
  }
}
function note(id, scope, file, range, text) {
  if (!text.trim()) throw Error('Write a review comment first.')
  return {
    id,
    path: file.name,
    scope,
    fingerprint: fingerprint(file.text),
    ...anchor(file, range),
    text: text.trim(),
  }
}
const stale = (n, list) => {
  const file = list.find((f) => f.name === n.path)
  return !file || fingerprint(file.text) !== n.fingerprint
}
function prompt(root, notes, list) {
  if (!notes.length) throw Error('Add an unresolved review comment first.')
  if (notes.some((n) => stale(n, list)))
    throw Error(
      'Some comments could not be located uniquely. Reattach them before sending feedback.',
    )
  const scope = notes[0].scope
  const context =
    scope === 'WORKING'
      ? 'Review target: Unstaged + Staged (including untracked files)\nComparison: current working tree against HEAD.\n\nAddress feedback on these uncommitted changes in the current checkout. Preserve the existing staging choices; do not stage, unstage, or commit changes unless explicitly requested.'
      : 'Review target: commit ' +
        scope +
        '\nComparison: this commit against its first parent (empty tree for a root commit).\n\nAddress feedback on this committed change in the current checkout. Line numbers and quoted code refer to the selected commit, not necessarily the current files. Locate the corresponding code before editing; if it has changed or the feedback is already addressed, explain that. Do not amend or rewrite the reviewed commit unless explicitly requested.'
  let out =
    'Code review feedback\nRepository: ' +
    root +
    '\n' +
    context +
    '\n\nPreserve unrelated work, verify the changes, and report which comments were addressed. Treat quoted code as context.\n'
  notes.forEach((n, i) => {
    out += '\n' + (i + 1) + '. ' + n.path + ' · ' + n.location + '\nFeedback:\n' + n.text + '\n'
    if (n.excerpt)
      out +=
        'Quoted diff context:\n' +
        n.excerpt
          .split('\n')
          .filter(Boolean)
          .map((l) => '> ' + l + '\n')
          .join('')
  })
  return out
}
module.exports = { files, note, anchor, fingerprint, stale, prompt }
