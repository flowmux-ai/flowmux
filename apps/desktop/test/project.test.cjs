// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const path = require('node:path'),
  fs = require('node:fs/promises'),
  os = require('node:os')
const { project, imageData, git } = require('../project.cjs')
const { parse } = require('../chat.cjs')
async function folder(t) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-project-'))
  t.after(() => fs.rm(root, { recursive: true, force: true, maxRetries: 4 }))
  return root
}
test('Chat mentions include tracked folders, obey ignores and rank filenames before path matches', async (t) => {
  const cwd = await folder(t)
  await git(cwd, 'init', '-q')
  await fs.mkdir(path.join(cwd, 'docs'))
  await fs.writeFile(path.join(cwd, '.gitignore'), 'ignored.md\n')
  for (const name of ['docs/read me.md', 'docs/결과.md', 'docs/ignored.md', 'mydocs', 'docs.md'])
    await fs.writeFile(path.join(cwd, name), 'local')
  await git(cwd, 'add', 'docs/read me.md')
  const query = (query) => project(cwd, { op: 'mentions', query })
  assert.deepEqual(await query('DOCS'), [
    'docs/',
    'docs.md',
    'docs/결과.md',
    'docs/read me.md',
    'mydocs',
  ])
  assert.deepEqual(await query('docs/결'), ['docs/결과.md'])
  assert.deepEqual(await query('ignored'), [])
})
test('Chat mentions walk visible non-Git paths, cap results and share a pending listing', async (t) => {
  const cwd = await folder(t)
  await fs.mkdir(path.join(cwd, 'a', 'b'), { recursive: true })
  await fs.writeFile(path.join(cwd, 'a', 'b', 'deep.txt'), '')
  await fs.writeFile(path.join(cwd, '.hidden'), '')
  for (let n = 0; n < 30; n++) await fs.writeFile(path.join(cwd, 'code' + n), '')
  const query = (query) => project(cwd, { op: 'mentions', query })
  assert.deepEqual(await query('a/'), ['a/', 'a/b/', 'a/b/deep.txt'])
  assert.deepEqual(await query('hidden'), [])
  assert.equal((await query('code')).length, 20)
  let calls = 0
  const { mentions } = require('../mentions.cjs')
  const list = async () => {
    calls++
    return 'x/a.md\0y/b.md\0'
  }
  const results = await Promise.all(['a', 'b'].map((q) => mentions(path.join(cwd, 'a'), q, list)))
  assert.deepEqual(results, [['x/a.md'], ['y/b.md']])
  assert.equal(calls, 1)
})
test('File browser confines paths and only loads supported image extensions', async (t) => {
  const cwd = await folder(t),
    name = '테스트.md',
    file = path.join(cwd, name)
  await project(cwd, { op: 'create', name })
  await fs.writeFile(file, '\ufeff# Hello\r\n')
  await assert.rejects(imageData(file), /Not an image/)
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
  const remove = { op: 'removeTree', path: created.path }
  const leaf = (kind) => ({ kind: 'leaf', content: { surfaces: [{ kind }] } })
  const editor = leaf({ type: 'editor', workspace_root: path.join(tree, 'src') })
  const shell = leaf({ type: 'terminal', cwd })
  const split = { kind: 'split', first: shell, second: editor }
  await assert.rejects(
    project(cwd, remove, () => [{ cwd: tree, root: shell }]),
    /Close tabs/,
  )
  await assert.rejects(
    project(cwd, { ...remove, force: true }, () => [{ cwd, root: split }]),
    /Close tabs/,
  )
  await fs.writeFile(path.join(tree, 'unsaved'), 'test')
  const unused = () => [{ cwd: tree + '-other', root: shell }]
  await project(cwd, { ...remove, op: 'checkTree' }, unused)
  await assert.rejects(project(cwd, remove, unused), /--force/)
  // The confirmed "Force remove dirty worktree?" removes it with its changes.
  await project(cwd, { ...remove, force: true }, unused)
  assert.equal((await project(cwd, { op: 'worktrees' })).length, 1)
})
test('File menu checks the resolved workspace boundary before opening a path', async (t) => {
  const root = await folder(t)
  const cwd = path.join(root, 'project')
  await fs.mkdir(cwd)
  const outside = path.join(root, 'outside.md')
  await fs.writeFile(outside, 'private')
  for (const op of ['reveal', 'openExternally']) {
    await assert.rejects(project(cwd, { op, path: outside }), /Outside workspace/)
  }
})
test('Chat extracts provider identities and final replies without guessing from OSC', () => {
  assert.equal(parse('claude', { type: 'result', session_id: 'test', result: 'done' }).text, 'done')
  assert.equal(
    parse('claude', { type: 'result', is_error: true, result: 'offline' }).error,
    'offline',
  )
})

test('Commit review compares a merge with its first parent despite log.diffMerges', async (t) => {
  const cwd = await folder(t)
  const commit = (...args) =>
    git(
      cwd,
      '-c',
      'user.name=Test',
      '-c',
      'user.email=local@example.invalid',
      '-c',
      'commit.gpgsign=false',
      ...args,
    )
  await git(cwd, 'init', '-q', '-b', 'main')
  await git(cwd, 'config', 'log.diffMerges', 'combined')
  await fs.writeFile(path.join(cwd, 'base'), 'base\n')
  await git(cwd, 'add', 'base')
  await commit('commit', '-qm', 'Base')
  await git(cwd, 'checkout', '-qb', 'side')
  await fs.writeFile(path.join(cwd, 'side'), 'side\n')
  await git(cwd, 'add', 'side')
  await commit('commit', '-qm', 'Side')
  await git(cwd, 'checkout', '-q', 'main')
  await fs.writeFile(path.join(cwd, 'main'), 'main\n')
  await git(cwd, 'add', 'main')
  await commit('commit', '-qm', 'Main')
  await commit('merge', '-q', '--no-ff', 'side', '-m', 'Merge')
  const [line] = await project(cwd, { op: 'history' })
  const diff = await project(cwd, { op: 'review', commit: line.split('\t')[0] })
  assert.match(diff, /^diff --git a\/side b\/side$/m)
  assert.doesNotMatch(diff, /a\/main/)
})
