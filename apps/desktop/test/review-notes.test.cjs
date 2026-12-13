// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { files, note, stale, prompt, fingerprint } = require('../review-notes.cjs')

const diff = [
  'diff --git a/src/a.js b/src/a.js',
  'index 1..2 100644',
  '--- a/src/a.js',
  '+++ b/src/a.js',
  '@@ -10,3 +10,3 @@ function a() {',
  ' keep',
  '-old',
  '+new',
  ' tail',
  '',
].join('\n')

test('Review rows carry old and new line numbers and anchor comments like GTK', () => {
  const [file] = files(diff)
  assert.equal(file.name, 'src/a.js')
  const numbered = file.rows.filter((r) => r.old || r.new)
  assert.deepEqual(
    numbered.map((r) => [r.text, r.old, r.new]),
    [
      [' keep', 10, 10],
      ['-old', 11, undefined],
      ['+new', undefined, 11],
      [' tail', 12, 12],
    ],
  )
  const start = file.rows.findIndex((r) => r.text === '-old')
  const line = note('1', 'WORKING', file, [start, start + 1], '  rename this  ')
  assert.equal(line.location, 'old lines 11–11, new lines 11–11')
  assert.equal(line.excerpt, '-old\n+new\n')
  assert.equal(line.text, 'rename this')
  assert.equal(note('2', 'WORKING', file, null, 'x').location, 'Whole file')
  assert.throws(() => note('3', 'WORKING', file, [0, 0], 'x'), /Select code lines/)
  assert.throws(() => note('4', 'WORKING', file, null, ' '), /Write a review comment/)

  const out = prompt('/repo', [line], [file])
  assert.match(out, /^Code review feedback\nRepository: \/repo\nReview target: Unstaged \+ Staged/)
  assert.match(out, /\n1\. src\/a\.js · old lines 11–11, new lines 11–11\nFeedback:\nrename this\n/)
  assert.match(out, /Quoted diff context:\n> -old\n> \+new\n$/)
  assert.match(prompt('/repo', [{ ...line, scope: 'a'.repeat(40) }], [file]), /commit a{40}/)

  // A changed file diff asks for Reattach before feedback can be sent.
  const changed = files(diff.replace('+new', '+newer'))
  assert.notEqual(fingerprint(changed[0].text), line.fingerprint)
  assert.ok(stale(line, changed))
  assert.throws(() => prompt('/repo', [line], changed), /Reattach/)
  assert.throws(() => prompt('/repo', [], [file]), /unresolved review comment/)
})
