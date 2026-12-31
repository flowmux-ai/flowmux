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
// A minimal ZIP: local headers, central directory and end record.
function zip(entries) {
  const locals = [],
    central = []
  let offset = 0
  for (const [name, text, deflate] of entries) {
    const raw = Buffer.from(text),
      data = deflate ? require('node:zlib').deflateRawSync(raw) : raw,
      file = Buffer.from(name)
    const local = Buffer.alloc(30)
    local.writeUInt32LE(0x04034b50, 0)
    local.writeUInt16LE(deflate ? 8 : 0, 8)
    local.writeUInt32LE(data.length, 18)
    local.writeUInt32LE(raw.length, 22)
    local.writeUInt16LE(file.length, 26)
    const head = Buffer.alloc(46)
    head.writeUInt32LE(0x02014b50, 0)
    head.writeUInt16LE(deflate ? 8 : 0, 10)
    head.writeUInt32LE(data.length, 20)
    head.writeUInt32LE(raw.length, 24)
    head.writeUInt16LE(file.length, 28)
    head.writeUInt32LE(offset, 42)
    locals.push(local, file, data)
    central.push(head, file)
    offset += 30 + file.length + data.length
  }
  const dir = Buffer.concat(central),
    end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054b50, 0)
  end.writeUInt16LE(entries.length, 10)
  end.writeUInt32LE(dir.length, 12)
  end.writeUInt32LE(offset, 16)
  return Buffer.concat([...locals, dir, end])
}
test('Pictures load as data and a .lottie archive as its animation JSON', async (t) => {
  const cwd = await folder(t)
  const svg = path.join(cwd, 'icon.svg')
  await fs.writeFile(svg, '<svg xmlns="http://www.w3.org/2000/svg"/>')
  assert.match(await imageData(svg), /^data:image\/svg\+xml;base64,/)
  const anim = path.join(cwd, 'a.lottie')
  await fs.writeFile(
    anim,
    zip([
      ['manifest.json', '{"animations":[{"id":"a"}]}'],
      ['themes/t.json', '{"theme":1}'],
      ['animations/a.json', '{"v":"5.7.0"}', true],
      ['animations/b.json', '{"v":"other"}'],
    ]),
  )
  assert.equal(await imageData(anim), '{"v":"5.7.0"}')
  await fs.writeFile(
    anim,
    zip([
      ['manifest.json', '{}'],
      ['x.json', '{"v":1}'],
    ]),
  )
  assert.equal(await imageData(anim), '{"v":1}')
  for (const deflate of [true, false]) {
    const inconsistent = zip([['animations/a.json', '{"v":1}', deflate]])
    const directory = inconsistent.readUInt32LE(inconsistent.length - 6)
    inconsistent.writeUInt32LE(123, directory + 24)
    await fs.writeFile(anim, inconsistent)
    await assert.rejects(imageData(anim), /Damaged .lottie/)
  }
  await fs.truncate(anim, 16 * 1024 * 1024 + 1)
  await assert.rejects(imageData(anim), /16 MiB/)
  await fs.writeFile(anim, zip([['manifest.json', '{}']]))
  await assert.rejects(imageData(anim), /No Lottie JSON/)
})
test('Image Preview draws SVG and Lottie documents and leaves other JSON to the editor', () => {
  const { vectorType } = require('../vector.cjs')
  const lottie = '{"v":"5.7.0","fr":30,"ip":0,"op":30,"w":10,"h":10,"layers":[]}'
  assert.equal(vectorType('icon.SVG', '<svg/>'), 'svg')
  assert.equal(vectorType('icon.svg', ' '.repeat(4 * 1024 * 1024 + 1)), undefined)
  assert.equal(vectorType('spinner.json', lottie), 'lottie')
  for (const text of ['{"name":"x","version":"1.0.0"}', '{"layers":[]}', lottie.slice(0, -1), lottie.replace('30', '0'), 'null'])
    assert.equal(vectorType('package.json', text), undefined)
  assert.equal(vectorType('notes.md', lottie), undefined)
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
  assert.match(diff, /\+new text\n\+second\n\\ No newline at end of file\n/)
  assert.doesNotMatch(diff, /\+hidden/)
  assert.match(diff, /Binary file/)
  assert.equal(await git(cwd, 'status', '--porcelain'), before)
})
test('Review before the first commit shows the working copy once and preserves staging', async (t) => {
  const cwd = await folder(t)
  await git(cwd, 'init', '-q')
  await fs.writeFile(path.join(cwd, 'a'), 'staged\n')
  await git(cwd, 'add', 'a')
  await fs.writeFile(path.join(cwd, 'a'), 'edited\n')
  const diff = await project(cwd, { op: 'review' })
  assert.equal(diff.match(/^diff --git /gm).length, 1)
  assert.match(diff, /\+edited/)
  assert.doesNotMatch(diff, /staged/)
  assert.equal((await git(cwd, 'show', ':a')).trim(), 'staged')
})
test('Review shows a file removed only from the index once, against its committed version', async (t) => {
  const cwd = await folder(t)
  await git(cwd, 'init', '-q')
  await fs.mkdir(path.join(cwd, 'sub'))
  await fs.writeFile(path.join(cwd, 'sub', '[a] b.txt'), 'same\nold\n')
  await fs.writeFile(path.join(cwd, 'sub', 'a b.txt'), 'gone\n')
  await git(cwd, 'add', '.')
  await git(cwd, '-c', 'user.name=Test', '-c', 'user.email=local@example.invalid',
    '-c', 'commit.gpgsign=false', 'commit', '-qm', 'Initial')
  await git(cwd, 'rm', '-rq', '--cached', 'sub')
  await fs.rm(path.join(cwd, 'sub', 'a b.txt'))
  await fs.writeFile(path.join(cwd, 'sub', '[a] b.txt'), 'same\nnew')
  const before = await git(cwd, 'status', '--porcelain')
  const diff = await project(path.join(cwd, 'sub'), { op: 'review' })
  assert.equal(diff.match(/^diff --git /gm).length, 2)
  assert.match(diff, /^--- a\/sub\/\[a\] b\.txt\t?\n\+\+\+ b\/sub\/\[a\] b\.txt\t?\n@@ -1,2 \+1,2 @@\n same\n-old\n\+new\n\\ No newline/m)
  assert.match(diff, /-gone/)
  assert.equal(await git(cwd, 'status', '--porcelain'), before)
})
test('Review keeps one target and its comment for type changes and quoted names', {
  skip: process.platform === 'win32',
}, async (t) => {
  const { files, note, prompt, settle, stale } = require('../review-notes.cjs')
  const cwd = await folder(t)
  const commit = () => git(cwd, '-c', 'user.name=Test', '-c', 'user.email=local@example.invalid',
    '-c', 'commit.gpgsign=false', 'commit', '-qm', 'Initial')
  const review = async () => files(await project(cwd, { op: 'review' }))
  await git(cwd, 'init', '-q')
  await fs.writeFile(path.join(cwd, 'link'), 'regular\n')
  await git(cwd, 'add', '.')
  await commit()
  await fs.rm(path.join(cwd, 'link'))
  await fs.symlink('elsewhere', path.join(cwd, 'link'))
  await git(cwd, 'add', '.')
  const changed = await review()
  assert.deepEqual(changed.map((f) => [f.name, f.status]), [['link', 'T']])
  const at = changed[0].rows.findIndex((r) => r.text === '+elsewhere')
  const comment = note('1', 'WORKING', changed[0], [at, at], 'Check the target')
  assert.equal(comment.location, 'new lines 1–1')
  assert.deepEqual(settle([comment], await review(), 'WORKING'), [comment])

  await commit()
  const names = ['a"b.txt', 'back\\slash.txt', 'tab\there.txt', 'tab\\there.txt', 'new\nline.txt', 'bell\x07.txt']
  for (const name of names) await fs.writeFile(path.join(cwd, name), 'text\n')
  const before = await review()
  const notes = before.map((f, i) => note(String(i), 'WORKING', f, null, 'Keep'))
  assert.deepEqual(before.map((f) => f.name).sort(), [...names].sort())
  assert.match(prompt(cwd, notes, before), /^\d\. new\\nline\.txt · Whole file$/m)
  await git(cwd, 'add', '.')
  const staged = await review()
  assert.deepEqual(staged.map((f) => f.name).sort(), before.map((f) => f.name).sort())
  const kept = settle(notes, staged, 'WORKING')
  assert.equal(kept.length, names.length)
  assert.ok(kept.every((n) => !stale(n, staged)))
  await commit()
  for (const name of names.slice(2, 4)) await fs.writeFile(path.join(cwd, name), 'changed\n')
  assert.deepEqual((await review()).map((f) => [f.name, f.status]).sort(),
    names.slice(2, 4).map((name) => [name, 'M']).sort())
  await git(cwd, 'checkout', '-q', '.')
  await git(cwd, 'mv', 'a"b.txt', 'c"d.txt')
  assert.deepEqual((await review()).map((f) => [f.name, f.status]), [['c"d.txt', 'R']])
})
test('Review names files the same way under any Git prefix setting', async (t) => {
  const cwd = await folder(t)
  await git(cwd, 'init', '-q')
  await fs.writeFile(path.join(cwd, 'f.txt'), 'old\n')
  await git(cwd, 'add', '.')
  await git(cwd, '-c', 'user.name=Test', '-c', 'user.email=local@example.invalid',
    '-c', 'commit.gpgsign=false', 'commit', '-qm', 'Initial')
  await fs.writeFile(path.join(cwd, 'f.txt'), 'new\n')
  const commit = (await git(cwd, 'rev-parse', 'HEAD')).trim()
  for (const setting of ['diff.noprefix', 'diff.mnemonicPrefix']) {
    await git(cwd, 'config', setting, 'true')
    assert.match(await project(cwd, { op: 'review' }), /^diff --git a\/f\.txt b\/f\.txt$/m)
    assert.match(await project(cwd, { op: 'review', commit }), /^diff --git a\/f\.txt b\/f\.txt$/m)
    await git(cwd, 'config', '--unset', setting)
  }
})
test('Worktrees are listed by Git versions before 2.36', { skip: process.platform === 'win32' }, async (t) => {
  const root = await folder(t), cwd = path.join(root, 'project'), bin = path.join(root, 'bin')
  await fs.mkdir(cwd)
  await fs.mkdir(bin)
  await git(cwd, 'init', '-q')
  await git(cwd, '-c', 'user.name=Test', '-c', 'user.email=local@example.invalid',
    '-c', 'commit.gpgsign=false', 'commit', '-q', '--allow-empty', '-m', 'Initial')
  await git(cwd, 'worktree', 'add', '-q', '-b', 'topic', path.join(root, 'topic tree'))
  await git(cwd, 'worktree', 'lock', '--reason', 'in use', path.join(root, 'topic tree'))
  const expected = await project(cwd, { op: 'worktrees' })
  assert.equal(expected.length, 2)
  const real = require('node:child_process').execFileSync('which', ['git'], { encoding: 'utf8' }).trim()
  await fs.writeFile(path.join(bin, 'git'),
    `#!/bin/sh\ncase " $* " in *" worktree list "*" -z "*) echo "error: unknown switch" >&2; exit 129;; esac\nexec "${real}" "$@"\n`,
    { mode: 0o755 })
  const before = process.env.PATH
  process.env.PATH = bin + path.delimiter + before
  t.after(() => { process.env.PATH = before })
  assert.deepEqual(await project(cwd, { op: 'worktrees' }), expected)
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
  assert.deepEqual(await project(cwd, { op: 'history', skip: 50 }), [])
  assert.match(await project(cwd, { op: 'review', commit: line.split('\t')[0] }), /\+original/)
  await git(cwd, 'update-ref', 'refs/pull/41/head', 'HEAD')
  await git(cwd, 'update-ref', 'refs/pull/42/merge', 'HEAD')
  await git(cwd, 'config', 'color.status', 'always')
  const status = await project(cwd, { op: 'status' })
  assert.deepEqual(status.pulls, ['PR #41'])
  assert.equal(status.branch, (await git(cwd, 'branch', '--show-current')).trim())
  assert.equal(status.files, ' M sample.md')
  const tree = await project(cwd, { op: 'addTree', branch: 'work' })
  const trees = await project(cwd, { op: 'worktrees' })
  assert.equal(trees.length, 2)
  const created = trees.find((x) => x.branch === 'work')
  assert.match(created.head, /^[0-9a-f]{40,64}$/)
  assert.match(created.date, /^\d{4}-\d{2}-\d{2}$/)
  assert.equal(created.subject, 'Initial')
  assert.ok(Number.isFinite(Date.parse(created.committed)))
  assert.equal(trees[0].changes.unstaged, 1)
  await git(cwd, 'worktree', 'lock', '--reason', 'testing', tree)
  const locked = (await project(cwd, { op: 'worktrees' })).find(x => x.path === created.path)
  assert.equal(locked.reason, 'Locked testing')
  assert.equal(locked.locked, true)
  await git(cwd, 'worktree', 'unlock', tree)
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
  const alias = path.join(root, 'linked-checkout')
  await fs.symlink(tree, alias, 'junction')
  await fs.mkdir(path.join(tree, 'src'))
  const linked = leaf({ type: 'editor', workspace_root: path.join(alias, 'src') })
  const openDocument = leaf({
    type: 'editor', workspace_root: cwd,
    session: { open_files: [{ path: path.join(alias, 'sample.md') }] },
  })
  const used = () => [{ cwd, root: openDocument }]
  const active = (await project(cwd, { op: 'worktrees' }, used)).find(x => x.path === created.path)
  assert.equal(active.locked, true)
  assert.match(active.reason, /Close tabs/)
  await assert.rejects(project(cwd, { ...remove, force: true }, used), /Close tabs/)
  await assert.rejects(
    project(cwd, { ...remove, op: 'checkTree' }, () => [{ cwd: alias, root: shell }]),
    /Close tabs/,
  )
  await assert.rejects(project(cwd, remove, () => [{ cwd, root: linked }]), /Close tabs/)
  assert.equal((await fs.readFile(path.join(alias, 'sample.md'), 'utf8')).trimEnd(), 'original')
  await fs.rmdir(path.join(tree, 'src'))
  await fs.writeFile(path.join(tree, 'unsaved'), 'test')
  await assert.rejects(
    project(cwd, { ...remove, force: true }, () => [{ cwd, root: linked }]),
    /Close tabs/,
  )
  assert.equal(await fs.readFile(path.join(alias, 'unsaved'), 'utf8'), 'test')
  const unused = () => [{ cwd: tree + '-other', root: shell }]
  await project(cwd, { ...remove, op: 'checkTree' }, unused)
  await assert.rejects(project(cwd, remove, unused), /--force/)
  // The confirmed "Force remove dirty worktree?" removes it with its changes.
  await project(cwd, { ...remove, force: true }, unused)
  assert.equal((await project(cwd, { op: 'worktrees' })).length, 1)
  // A worktree whose folder was deleted by hand can still be removed.
  const gone = await project(cwd, { op: 'addTree', branch: 'gone' })
  await fs.rm(gone, { recursive: true })
  const pruned = (await project(cwd, { op: 'worktrees' }, unused)).find((x) => x.prunable)
  assert.match(pruned.reason, /^Prunable/)
  assert.equal(pruned.locked, false)
  await project(cwd, { op: 'checkTree', path: pruned.path }, unused)
  await project(cwd, { op: 'removeTree', path: pruned.path }, unused)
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

test('SSH review runs in the remote checkout only, including untracked files', {
  skip: process.platform === 'win32',
}, async (t) => {
  const ssh = require('../ssh-review.cjs')
  const cwd = path.join(await folder(t), "remote 'project")
  await fs.mkdir(cwd)
  await git(cwd, 'init', '-q')
  await fs.writeFile(path.join(cwd, 'new file'), 'remote-only')
  await fs.writeFile(path.join(cwd, 'tracked'), 'first')
  await git(cwd, 'add', 'tracked')
  await fs.writeFile(path.join(cwd, 'tracked'), 'second')
  const run = (file, args) => {
    assert.equal(file, '/usr/bin/ssh')
    assert.ok(args.includes('ProxyCommand=false'))
    return require('node:util').promisify(require('node:child_process').execFile)('sh', ['-c', args.at(-1)])
  }
  const target = { socket: '/unused', workspace: 'example', cwd }
  const result = await ssh.review(target, {}, run)
  assert.match(result.root, /^ssh:\/\/example\//)
  assert.match(result.diff, /\+remote-only/)
  assert.equal(result.diff.match(/^diff --git a\/tracked /gm).length, 1)
  assert.match(result.diff, /\+second/)
  assert.doesNotMatch(result.diff, /first/)
  // A file removed only from the index is compared with its committed version.
  await fs.writeFile(path.join(cwd, "it's [a].txt"), 'same\nold\n')
  await git(cwd, 'add', '.')
  await git(cwd, '-c', 'user.name=Test', '-c', 'user.email=local@example.invalid',
    '-c', 'commit.gpgsign=false', 'commit', '-qm', 'Initial')
  await git(cwd, 'rm', '-q', '--cached', "it's [a].txt", 'new file')
  await fs.writeFile(path.join(cwd, "it's [a].txt"), 'same\nnew\n')
  await fs.writeFile(path.join(cwd, 'tracked'), 'third')
  await fs.writeFile(path.join(cwd, 'added'), 'added')
  const before = await git(cwd, 'status', '--porcelain')
  const again = await ssh.review(target, {}, run)
  assert.deepEqual(require('../review-notes.cjs').files(again.diff).map((f) => f.name).sort(),
    ['added', "it's [a].txt", 'tracked'])
  assert.match(again.diff, /^ same\n-old\n\+new$/m)
  assert.equal(await git(cwd, 'status', '--porcelain'), before)
  await assert.rejects(ssh.review(target, { commit: 'invalid' }, run), /Invalid revision/)
  await assert.rejects(ssh.review(target, {}, async () => { throw Error('offline') }), /offline/)
})

test('Undo restores just the selected file and rejects changed content and outside paths', async (t) => {
  const { undo } = require('../chat-files.cjs')
  const cwd = await folder(t)
  const file = path.join(cwd, 'one')
  const edit = ['@@\n-old\n+new\n']
  await fs.writeFile(file, 'new\n')
  assert.equal(await undo(cwd, file, edit, () => false), false)
  assert.equal(await undo(cwd, file, edit, () => true), true)
  assert.equal(await fs.readFile(file, 'utf8'), 'old\n')
  await assert.rejects(undo(cwd, file, edit, () => true))
  await assert.rejects(undo(cwd, '../outside', edit, () => true))
  await fs.writeFile(file, 'new\n')
  await assert.rejects(undo(cwd, file, edit, async () => {
    await fs.writeFile(file, 'mine')
    return true
  }), /changed/)
  assert.equal(await fs.readFile(file, 'utf8'), 'mine')
})

test('Linked files stay visible without granting operations outside the workspace', {
  skip: process.platform === 'win32',
}, async (t) => {
  const cwd = await folder(t)
  const link = path.join(cwd, 'link')
  await fs.symlink('../outside', link)
  assert.equal((await project(cwd, { op: 'files' }))[0].link, true)
  await assert.rejects(project(cwd, { op: 'followLink', path: link }))
  await fs.unlink(link)
  await fs.writeFile(path.join(cwd, 'in'), 'text')
  await fs.symlink('in', link)
  assert.equal((await project(cwd, { op: 'followLink', path: link })).folder, false)
  await assert.rejects(project(cwd, { op: 'rename', path: link, name: 'new' }), /linked/)
})

test('Raster previews use pixel dimensions and accept files beyond 4 MiB', async t => {
  const file = path.join(await folder(t), 'preview.png')
  const bytes = Buffer.concat([Buffer.from(require('./local-image.cjs').png), Buffer.alloc(5 * 1024 * 1024)])
  await fs.writeFile(file, bytes)
  assert.match(await imageData(file), /^data:image\/png/)
  bytes.writeUInt32BE(9999, 16)
  bytes.writeUInt32BE(9999, 20)
  await fs.writeFile(file, bytes)
  await assert.rejects(imageData(file), /decoding limit/)
})

test('File opens preserve UTF-16 and image viewers, and flag files the editor cannot open', async t => {
  const root = await fs.mkdtemp(path.join(require('node:os').tmpdir(), 'fm-open-'))
  t.after(() => fs.rm(root, { recursive: true, force: true }))
  for (const [name, bytes, kind] of [
    ['x.txt', [255, 254, 65, 0], 'text'], ['x.png', [0], 'image'],
    ['x.svg', [...Buffer.from('<svg/>')], 'text'], ['bad.svg', [0, 1], 'binary'], ['x.lottie', [0, 1], 'image'], ['x.bin', [0, 1], 'binary'],
    ['latin1.csv', [99, 97, 102, 233, 10], 'binary'],
    ['cp949.csv', [0xc7, 0xd1, 0xb1, 0xdb, 10], 'binary'],
    // The sample can end inside a character.
    ['long.md', [97, ...Buffer.from('한'.repeat(4000))], 'text'], ['empty.md', [], 'text'],
  ]) {
    const file = path.join(root, name)
    await fs.writeFile(file, Buffer.from(bytes))
    assert.equal(await project(root, { op: 'fileKind', path: file }), kind)
  }
  const log = path.join(root, 'large.log')
  await fs.writeFile(log, 'line')
  await fs.truncate(log, 16 * 1024 * 1024 + 1)
  assert.equal(await project(root, { op: 'fileKind', path: log }), 'binary')
  await assert.rejects(project(root, { op: 'fileKind', path: __filename }), /Outside workspace/)
})

test('A case-only rename works where the new name already finds the file', async (t) => {
  const cwd = await folder(t)
  const file = path.join(cwd, 'readme.md')
  await fs.writeFile(file, 'text')
  // Act like a case-insensitive volume.
  const lstat = fs.lstat
  const alias = t.mock.method(fs, 'lstat', (name, ...rest) =>
    lstat(path.basename(String(name)) === 'README.md' ? file : name, ...rest))
  await project(cwd, { op: 'rename', path: file, name: 'README.md' })
  alias.mock.restore()
  assert.deepEqual(await fs.readdir(cwd), ['README.md'])
  const hard = path.join(cwd, 'hard.md')
  await fs.link(path.join(cwd, 'README.md'), hard)
  await assert.rejects(project(cwd, { op: 'rename', path: hard, name: 'README.md' }), /Already exists/)
  assert.equal((await fs.readdir(cwd)).length, 2)
})
