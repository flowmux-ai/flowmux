// SPDX-License-Identifier: GPL-3.0-or-later
// Review comments with diff line anchors, following GTK's review notes.
// A changed diff relocates a note by its code and nearby context; a note that
// matches nowhere or more than once needs Reattach.
// Git quotes a path that holds a quote, backslash or control character.
const letters = 'abtnvfr'
const escape = (s) =>
  s.replace(/[\x00-\x1f\x7f]/g, (c) => {
    const code = c.charCodeAt(0)
    return '\\' + (letters[code - 7] || code.toString(8).padStart(3, '0'))
  })
// A path in a diff header, written as Git writes it.
function quote(name) {
  const text = escape(name.replace(/["\\]/g, '\\$&'))
  return text === name ? name : '"' + text + '"'
}
const unquote = (s) =>
  s.replace(/\\(?:([0-7]{3})|(.))/g, (_, octal, c) =>
    octal ? String.fromCharCode(parseInt(octal, 8))
      : letters.includes(c) ? String.fromCharCode(letters.indexOf(c) + 7) : c)
function files(diff) {
  const list = diff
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
      // Git leaves spaces unquoted, including a literal " b/" inside the path.
      const header = text.split('\n', 1)[0]
      const target = /^(?:rename|copy) to (.+)$/m.exec(body)?.[1]
      const quoted = /^"(.+)"$/.exec(target)?.[1] ?? /^"a\/(.+)" "b\/\1"$/.exec(header)?.[1]
      const name =
        (quoted && unquote(quoted)) ?? target ?? /^a\/(.+) b\/\1$/.exec(header)?.[1] ?? header
      return { name, status: status(body), text: body, rows }
    })
  // Git splits a type change, such as a file that became a link, into a
  // deletion and an addition. Review it as one file.
  return list.reduce((all, file) => {
    const last = all.at(-1)
    if (last?.name !== file.name) return [...all, file]
    const rows = [...last.rows.filter((r) => r.text), ...file.rows]
    all[all.length - 1] = { ...file, status: 'T', text: last.text + file.text, rows }
    return all
  }, [])
}
// Git's status letter, read from the header. An untracked file has no index line.
function status(body) {
  const header = body.split('\n@@ ', 1)[0]
  const has = (re) => re.test(header)
  if (has(/^rename from /m)) return 'R'
  if (has(/^copy from /m)) return 'C'
  if (has(/^deleted file mode /m)) return 'D'
  if (!has(/^(index|old mode) /m)) return '?'
  return has(/^new file mode /m) ? 'A' : 'M'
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
  const code = (list) => list.filter((r) => r.old || r.new).map((r) => r.text)
  return {
    location: parts.join(', '),
    excerpt: rows.map((r) => r.text + '\n').join(''),
    range,
    before: code(file.rows.slice(Math.max(0, range[0] - 3), range[0])),
    after: code(file.rows.slice(range[1] + 1, range[1] + 4)),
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
const isCode = (s) => /^[ +-]/.test(s)
const codeText = (s) => s.slice(1).replace(/^[ \t]+/, '')
function score(actual, saved) {
  let n = 0
  for (let i = 0; i < Math.min(actual.length, saved.length); i++) {
    if (codeText(actual[i]) !== codeText(saved[i])) break
    if (codeText(actual[i])) n++
  }
  return n
}
// GTK's locate: match the selected code on the same diff side, then prefer
// the candidates whose surrounding code still matches.
function locate(n, file) {
  const selected = n.excerpt.split('\n').filter(isCode)
  if (!selected.length) return
  const newSide = selected.every((s) => s[0] !== '-')
  const oldSide = !newSide && selected.every((s) => s[0] !== '+')
  const side = (s) => (!newSide || s[0] !== '-') && (!oldSide || s[0] !== '+')
  const numbered = (r) => r.old !== undefined || r.new !== undefined
  const code = file.rows.map((r, i) => [r, i]).filter(([r]) => numbered(r) && side(r.text))
  const found = []
  for (let k = 0; k + selected.length <= code.length; k++) {
    const window = code.slice(k, k + selected.length)
    const same = window.every(
      ([r], j) =>
        (newSide || oldSide || r.text[0] === selected[j][0]) &&
        codeText(r.text) === codeText(selected[j]),
    )
    if (!same) continue
    const start = window[0][1],
      end = window.at(-1)[1]
    // Opposite-side lines can be skipped, but a hunk boundary breaks the selection.
    if (file.rows.slice(start, end + 1).some((row) => row.text.startsWith('@@ '))) continue
    const near = (rows) => rows.filter((r) => numbered(r) && side(r.text)).map((r) => r.text)
    let before = []
    for (let i = start - 1; i >= 0 && numbered(file.rows[i]); i--) before.push(file.rows[i])
    let after = []
    for (let i = end + 1; i < file.rows.length && numbered(file.rows[i]); i++)
      after.push(file.rows[i])
    found.push({
      range: [start, end],
      score:
        score(near(before), [...(n.before || [])].reverse().filter(side)) +
        score(near(after), (n.after || []).filter(side)),
    })
  }
  const best = Math.max(0, ...found.map((f) => f.score))
  const top = found.filter((f) => f.score === best)
  return top.length === 1 ? top[0].range : undefined
}
// Bring notes up to date with the current diff. Returns the same array when
// nothing changed.
function refresh(notes, list, scope) {
  let changed = false
  const next = notes.map((n) => {
    if (n.scope !== scope) return n
    const file = list.find((f) => f.name === n.path)
    if (!file || fingerprint(file.text) === n.fingerprint) return n
    const range = n.excerpt ? locate(n, file) : null
    if (range === undefined) return n
    changed = true
    return { ...n, ...anchor(file, range), fingerprint: fingerprint(file.text) }
  })
  return changed ? next : notes
}
const stale = (n, list) => {
  const file = list.find((f) => f.name === n.path)
  return !file || fingerprint(file.text) !== n.fingerprint
}
// As in GTK, feedback leaves out comments whose code is no longer in the diff.
function settle(notes, list, scope) {
  const next = refresh(notes, list, scope)
  const kept = next.filter((n) => n.scope !== scope || !stale(n, list))
  return kept.length === next.length ? next : kept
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
    out += '\n' + (i + 1) + '. ' + escape(n.path) + ' · ' + n.location + '\nFeedback:\n' + n.text + '\n'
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
module.exports = { files, quote, note, anchor, fingerprint, stale, prompt, locate, refresh, settle }
