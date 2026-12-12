// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const path = require('node:path'),
  fs = require('node:fs/promises'),
  os = require('node:os')
const { project, fileData, writeFile, git } = require('../project.cjs')
const { parse } = require('../chat.cjs')
async function folder(t) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-project-'))
  t.after(() => fs.rm(root, { recursive: true, force: true, maxRetries: 4 }))
  return root
}
test('Editor preserves BOM and rejects conflicting saves, file browser confines paths', async (t) => {
  const cwd = await folder(t),
    name = '테스트.md',
    file = path.join(cwd, name)
  await project(cwd, { op: 'create', name })
  await fs.writeFile(file, '\ufeff# Hello\r\n')
  const data = await fileData(file)
  assert.equal(data.content, '# Hello\r\n')
  const version = await writeFile(file, '# Saved\r\n', data.version)
  assert.equal(await fs.readFile(file, 'utf8'), '\ufeff# Saved\r\n')
  await assert.rejects(writeFile(file, 'wrong', data.version), /changed/)
  assert.equal((await fileData(file)).version, version)
  await assert.rejects(project(cwd, { op: 'files', path: path.dirname(cwd) }))
  await assert.rejects(project(cwd, { op: 'create', name: '../escape' }))
  await project(cwd, { op: 'rename', path: file, name: 'renamed.md' })
  assert.equal((await project(cwd, { op: 'files' }))[0].name, 'renamed.md')
})
test('Review includes untracked UTF-8 changes without staging files, ignored paths or binary data', async (t) => {
  const cwd = await folder(t)
  await git(cwd, 'init', '-q')
  await fs.writeFile(path.join(cwd, '.gitignore'), 'ignored.txt\n')
  await fs.writeFile(path.join(cwd, 'ignored.txt'), 'hidden')
  await fs.writeFile(path.join(cwd, '한글 파일.md'), 'new text\nsecond')
  await fs.writeFile(path.join(cwd, 'image.bin'), Buffer.from([0, 255, 1]))
  const before = await git(cwd, 'status', '--porcelain')
  const diff = await project(cwd, { op: 'review' })
  assert.match(diff, /한글 파일.md/)
  assert.match(diff, /\+new text\n\+second/)
  assert.doesNotMatch(diff, /\+hidden/)
  assert.match(diff, /Binary file/)
  assert.equal(await git(cwd, 'status', '--porcelain'), before)
})
test('Git history, diff, worktree create, dirty refusal and clean removal', async (t) => {
  const root = await folder(t),
    cwd = path.join(root, 'project')
  await fs.mkdir(cwd)
  await git(cwd, 'init')
  await fs.writeFile(path.join(cwd, 'sample.md'), 'original\n')
  await git(cwd, 'add', 'sample.md')
  await git(
    cwd,
    '-c',
    'user.name=Test',
    '-c',
    'user.email=local@example.invalid',
    '-c',
    'commit.gpgsign=false',
    'commit',
    '-m',
    'Initial',
  )
  await fs.writeFile(path.join(cwd, 'sample.md'), 'changed\n')
  assert.match(await project(cwd, { op: 'review' }), /\+changed/)
  const [line] = await project(cwd, { op: 'history' })
  assert.match(await project(cwd, { op: 'review', commit: line.split('\t')[0] }), /\+original/)
  await git(cwd, 'update-ref', 'refs/pull/41/head', 'HEAD')
  await git(cwd, 'update-ref', 'refs/pull/42/merge', 'HEAD')
  const status = await project(cwd, { op: 'status' })
  assert.match(status, /PR #41/)
  assert.doesNotMatch(status, /PR #42/)
  const tree = await project(cwd, { op: 'addTree', branch: 'work' })
  const trees = await project(cwd, { op: 'worktrees' })
  assert.equal(trees.length, 2)
  const created = trees.find((x) => x.branch === 'work')
  await fs.writeFile(path.join(tree, 'unsaved'), 'test')
  await assert.rejects(project(cwd, { op: 'removeTree', path: created.path }))
  await fs.unlink(path.join(tree, 'unsaved'))
  await project(cwd, { op: 'removeTree', path: created.path })
  assert.equal((await project(cwd, { op: 'worktrees' })).length, 1)
})
test('Chat extracts provider identities and final replies without guessing from OSC', () => {
  assert.equal(parse('codex', { type: 'thread.started', thread_id: 'test' }).sessionId, 'test')
  assert.equal(
    parse('codex', { type: 'item.completed', item: { type: 'agent_message', text: 'response' } })
      .text,
    'response',
  )
  assert.equal(parse('claude', { type: 'result', session_id: 'test', result: 'done' }).text, 'done')
  assert.equal(
    parse('claude', { type: 'result', is_error: true, result: 'offline' }).error,
    'offline',
  )
})
