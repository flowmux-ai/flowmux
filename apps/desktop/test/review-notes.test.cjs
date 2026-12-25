// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { files, note, stale, prompt, fingerprint, refresh, settle } = require('../review-notes.cjs')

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

test('A review selection split across hunks requires reattachment', () => {
  const parse = (body) => files('diff --git a/a b/a\n' + body)
  const [file] = parse('@@ -0,0 +1,2 @@\n+foo\n+bar\n')
  const saved = note('1', 'WORKING', file, [1, 2], 'keep together')
  const split = parse('@@ -0,0 +1 @@\n+foo\n@@ -100,0 +101 @@\n+bar\n')
  const [next] = refresh([saved], split, 'WORKING')
  assert.equal(next, saved)
  assert.ok(stale(next, split))
  const together = parse('@@ -10 +11,2 @@\n+foo\n-old\n+bar\n')
  assert.equal(stale(refresh([saved], together, 'WORKING')[0], together), false)
})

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

test('A directory ending in " b" keeps comments bound to the complete path', () => {
  const first = diff.replaceAll('src/a.js', 'alpha b/index.js')
  const second = diff.replaceAll('src/a.js', 'beta b/index.js').replace('+new', '+second')
  const both = files(first + second)
  const comment = note('1', 'WORKING', both[1], null, 'Check the second file')
  assert.equal(stale(comment, both), false)
  assert.match(prompt('/repo', [comment], both), /beta b\/index\.js · Whole file/)
  assert.equal(
    files('diff --git a/x b/beta b/index.js\nrename from x\nrename to beta b/index.js\n')[0].name,
    'beta b/index.js',
  )
})

test('A changed diff relocates notes by code and context, or asks for Reattach', () => {
  const [file] = files(diff)
  const i = file.rows.findIndex((r) => r.text === '+new')
  const line = note('1', 'WORKING', file, [i, i], 'check')
  const whole = note('2', 'WORKING', file, null, 'file')
  // Two lines added above the hunk move the code without changing it.
  const moved = files(diff.replace('@@ -10,3 +10,3 @@', '@@ -12,3 +12,3 @@'))
  const other = { ...line, id: '3', scope: 'a'.repeat(40) }
  const [a, b, untouched] = refresh([line, whole, other], moved, 'WORKING')
  assert.equal(untouched, other)
  assert.ok(!stale(untouched, [file]))
  const saved = [line, whole]
  assert.equal(refresh(saved, moved, other.scope), saved)
  assert.equal(a.location, 'new lines 13–13')
  assert.equal(a.text, 'check')
  assert.ok(!stale(a, moved) && !stale(b, moved))
  assert.equal(refresh([a, b], moved, 'WORKING')[0], a)
  // The same code twice with no distinguishing context stays unattached.
  const twice = files(diff.replace(' tail', '+new\n tail'))
  assert.ok(stale(refresh([line], twice, 'WORKING')[0], twice))
  // Removed code cannot be relocated.
  const gone = files(diff.replace('+new', '+other'))
  assert.ok(stale(refresh([line], gone, 'WORKING')[0], gone))
})

test('Feedback keeps moved comments and leaves out those whose code or file is gone', () => {
  const list = files(diff + diff.replaceAll('src/a.js', 'src/b.js'))
  const at = list[0].rows.findIndex((r) => r.text === '+new')
  const a = note('a', 'WORKING', list[0], [at, at], 'on a')
  const b = note('b', 'WORKING', list[1], [at, at], 'on b')
  const other = { ...a, id: 'c', scope: 'a'.repeat(40) }
  // The agent reverted a.js and moved the code in b.js.
  const now = files(
    diff.replaceAll('src/a.js', 'src/b.js').replace('@@ -10,3 +10,3 @@', '@@ -12,3 +12,3 @@'),
  )
  assert.throws(() => prompt('/repo', refresh([a, b], now, 'WORKING'), now), /Reattach/)
  const kept = settle([a, b, other], now, 'WORKING')
  assert.deepEqual(kept.map((n) => n.id), ['b', 'c'])
  const text = prompt('/repo', kept.slice(0, 1), now)
  assert.match(text, /1\. src\/b\.js · new lines 13–13\nFeedback:\non b/)
  assert.ok(!text.includes('on a'))
  const same = [a, b]
  assert.equal(settle(same, list, 'WORKING'), same)
})

test('Review lists the Git status of each file', () => {
  const status = (body) => files('diff --git a/x b/x\n' + body)[0].status
  assert.equal(files(diff)[0].status, 'M')
  assert.equal(status('new file mode 100644\nindex 0..1\n--- /dev/null\n+++ b/x\n'), 'A')
  assert.equal(status('new file mode 100644\n--- /dev/null\n+++ b/x\n@@ -0,0 +1 @@\n+a\n'), '?')
  assert.equal(status('Untracked link or directory\n'), '?')
  assert.equal(status('deleted file mode 100644\nindex 1..0\n'), 'D')
  assert.equal(status('similarity index 100%\nrename from w\nrename to x\n'), 'R')
  assert.equal(status('old mode 100644\nnew mode 100755\n'), 'M')
  assert.equal(status('index 1..2\n@@ -1 +1 @@\n-a\n+b\rrename from w\n'), 'M')
})
