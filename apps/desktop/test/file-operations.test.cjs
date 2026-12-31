// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const { test } = require('node:test')
const { randomUUID } = require('node:crypto')
const fs = require('node:fs/promises')
const path = require('node:path')
const os = require('node:os')
const { project } = require('../project.cjs')

async function fixture(t) {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-files-')))
  t.after(() => fs.rm(root, { recursive: true, force: true, maxRetries: 4 }))
  const dir = path.join(root, '프로젝트')
  const child = path.join(dir, 'file.md')
  const sibling = path.join(root, 'file.md')
  await fs.mkdir(dir)
  await fs.writeFile(child, 'one')
  await fs.writeFile(sibling, 'two')
  const run = (action, paths, target = root, job = randomUUID()) =>
    project(root, { op: 'fileOperation', id: 'test', job, action, paths, path: target })
  return { root, dir, child, sibling, run }
}

test('Copy keeps extensions, dot files, nested selections and occupied names intact', async (t) => {
  const { root, dir, child, sibling, run } = await fixture(t)
  const dot = path.join(root, '.env')
  await fs.writeFile(dot, 'local')
  for (let i = 1; i <= 2; i++) {
    const result = await run('copy', [dir, child, sibling, dot], sibling)
    assert.equal(result.error, '')
    assert.equal(result.done.length, 4)
    const suffix = i === 1 ? ' copy' : ' copy 2'
    assert.equal(await fs.readFile(path.join(root, '프로젝트' + suffix, 'file.md'), 'utf8'), 'one')
    assert.equal(await fs.readFile(path.join(root, 'file' + suffix + '.md'), 'utf8'), 'two')
    assert.equal(await fs.readFile(dot + suffix, 'utf8'), 'local')
  }
  assert.equal(await fs.readFile(sibling, 'utf8'), 'two')
  assert.equal((await fs.readdir(root)).length, 9)
})

test('Copy preserves the extension of a directory bundle on every collision', async (t) => {
  const { root, run } = await fixture(t)
  const bundle = path.join(root, 'Example.app')
  await fs.mkdir(bundle)
  await fs.writeFile(path.join(bundle, 'Info'), 'bundle')
  for (const name of ['Example copy.app', 'Example copy 2.app']) {
    assert.equal((await run('copy', [bundle])).error, '')
    assert.equal(await fs.readFile(path.join(root, name, 'Info'), 'utf8'), 'bundle')
  }
})

test('Copy keeps the full name of a dotted directory that is not a bundle', async (t) => {
  const { root, run } = await fixture(t)
  const folder = path.join(root, 'app.v1')
  await fs.mkdir(folder)
  await fs.writeFile(path.join(folder, 'main.rs'), 'source')
  for (const name of ['app.v1 copy', 'app.v1 copy 2']) {
    assert.equal((await run('copy', [folder])).error, '')
    assert.equal(await fs.readFile(path.join(root, name, 'main.rs'), 'utf8'), 'source')
  }
  await assert.rejects(fs.stat(path.join(root, 'app copy.v1')), { code: 'ENOENT' })
})

test('File rows follow GTK folder-first lowercase UTF-8 order independently of locale', async (t) => {
  const { root } = await fixture(t)
  for (const file of ['문서.md', 'z', 'B', 'alpha', 'A.md', '🌟', '字', '\uE000'])
    await fs.writeFile(path.join(root, file), '')
  const rows = await project(root, { op: 'files' })
  assert.deepEqual(
    rows.map((row) => row.name),
    ['프로젝트', 'A.md', 'alpha', 'B', 'file.md', 'z', '字', '문서.md', '\uE000', '🌟'],
  )
})

test('Partial cut reports the completed prefix and leaves the rest available to retry', async (t) => {
  const { root, dir, child, sibling, run } = await fixture(t)
  const leftover = path.join(root, 'other.md')
  await fs.writeFile(leftover, 'three')
  const files = [sibling, dir, leftover]
  const first = await run('cut', files, dir)
  assert.match(first.error, /into itself/)
  assert.deepEqual(first.done, [sibling])
  assert.deepEqual(first.moved, [[sibling, path.join(dir, 'file copy.md')]])
  assert.equal(await fs.readFile(first.moved[0][1], 'utf8'), 'two')
  assert.equal(await fs.readFile(child, 'utf8'), 'one')
  assert.equal(await fs.readFile(leftover, 'utf8'), 'three')
  await assert.rejects(fs.stat(sibling), { code: 'ENOENT' })
  const retry = await run('cut', files.slice(1), root)
  assert.equal(retry.error, '')
  assert.deepEqual(retry.moved, [])
  assert.deepEqual(retry.done, [dir, leftover])
})

test('Moving a directory does not separately move its selected descendants', async (t) => {
  const { root, dir, child, run } = await fixture(t)
  const target = path.join(root, 'target')
  await fs.mkdir(target)
  const result = await run('cut', [dir, child], target)
  assert.equal(result.error, '')
  assert.equal(await fs.readFile(path.join(target, '프로젝트', 'file.md'), 'utf8'), 'one')
  assert.deepEqual(await fs.readdir(target), ['프로젝트'])
  await assert.rejects(fs.stat(dir), { code: 'ENOENT' })
})

test('Workspace root, external paths and linked targets cannot be removed or used as escapes', async (t) => {
  const { root, dir, child, sibling, run } = await fixture(t)
  const outside = await fixture(t)
  for (const file of [root, path.join(root, 'a', '..'), outside.sibling]) {
    const result = await run('delete', [sibling, file])
    assert.match(result.error, /workspace root/)
    assert.deepEqual(result.done, [])
  }
  const link = path.join(root, 'outside')
  await fs.symlink(outside.dir, link, 'junction')
  for (const file of [link, path.join(link, 'file.md')])
    assert.match((await run('delete', [file])).error, /linked path|Outside workspace/)
  assert.match((await run('copy', [dir], link)).error, /Outside workspace/)
  assert.match((await run('cut', [dir], child)).error, /into itself/)
  assert.equal(await fs.readFile(outside.child, 'utf8'), 'one')
  assert.equal(await fs.readFile(sibling, 'utf8'), 'two')
})

test('Cancelling an active recursive paste cleans up only its partial copy', async (t) => {
  const { root, dir, child, run } = await fixture(t)
  const previous = dir + ' copy'
  await fs.mkdir(previous)
  const dest = dir + ' copy 2'
  const job = randomUUID()
  const query = (op, id = 'test') => project(root, { op, job, id })
  const original = fs.opendir
  const hook = t.mock.method(fs, 'opendir', async (name, ...args) => {
    if (name === dir) {
      assert.ok((await fs.stat(dest)).isDirectory())
      assert.equal(await query('cancelFiles', 'another-tab'), undefined)
      assert.equal(await query('fileProgress'), 0)
      assert.equal(await query('cancelFiles'), 0)
    }
    return original(name, ...args)
  })
  const stopped = await run('copy', [dir], root, job)
  hook.mock.restore()
  assert.equal(stopped.error, 'Operation cancelled')
  assert.deepEqual(stopped.done, [])
  assert.equal(await query('fileProgress'), undefined)
  await assert.rejects(fs.stat(dest), { code: 'ENOENT' })
  assert.equal(await fs.readFile(child, 'utf8'), 'one')
  assert.deepEqual(await fs.readdir(previous), [])
})

test('Cancel before resolving the root prevents any file changes', async (t) => {
  const { root, child, run } = await fixture(t)
  const job = randomUUID()
  const active = run('delete', [child], root, job)
  assert.equal(await project(root, { op: 'cancelFiles', job, id: 'test' }), 0)
  assert.equal((await active).error, 'Operation cancelled')
  assert.equal(await fs.readFile(child, 'utf8'), 'one')
})

test('Closing the tab or changing workspace stops its outstanding file jobs', async (t) => {
  const { root, dir, child, run } = await fixture(t)
  const { pruneFileJobs } = require('../file-operations.cjs')
  for (const paths of [new Map(), new Map([['test', dir]])]) {
    const active = run('delete', [child], root)
    pruneFileJobs(paths)
    assert.equal((await active).error, 'Operation cancelled')
    assert.equal(await fs.readFile(child, 'utf8'), 'one')
  }
})

test('Cross-volume cut copies the full tree before removing any original', async (t) => {
  const { root, child, dir, run } = await fixture(t)
  const target = path.join(root, 'other')
  await fs.mkdir(target)
  const rename = t.mock.method(fs, 'rename', async () => {
    throw Object.assign(Error('Cross-device'), { code: 'EXDEV' })
  })
  const result = await run('cut', [dir], target)
  rename.mock.restore()
  assert.equal(result.error, '')
  assert.equal(await fs.readFile(path.join(target, '프로젝트', 'file.md'), 'utf8'), 'one')
  await assert.rejects(fs.stat(child), { code: 'ENOENT' })
})

test(
  'Recursive paste preserves symbolic links without walking cycles',
  { skip: process.platform === 'win32' },
  async (t) => {
    const { dir, run } = await fixture(t)
    await fs.symlink('.', path.join(dir, 'loop'))
    assert.equal((await run('copy', [dir])).error, '')
    assert.equal(await fs.readlink(path.join(dir + ' copy', 'loop')), '.')
  },
)

test('Moving a file works on a volume without hard links and still never replaces one', async (t) => {
  const { root, dir, child, sibling, run } = await fixture(t)
  t.mock.method(fs, 'link', async () => {
    throw Object.assign(Error('no links'), { code: 'EPERM' })
  })
  const { error, moved } = await run('cut', [sibling], dir)
  assert.equal(error, '')
  assert.notEqual(moved[0][1], child)
  assert.equal(await fs.readFile(child, 'utf8'), 'one')
  assert.equal(await fs.readFile(moved[0][1], 'utf8'), 'two')
  await assert.rejects(fs.stat(sibling), { code: 'ENOENT' })
})

test('A file copied in one shown folder can be pasted in another', async (t) => {
  const from = await fixture(t), to = await fixture(t)
  const paste = (action) => to.run(action, [from.sibling])
  assert.match((await paste('copy')).error, /outside paths/)
  await project(from.root, { op: 'files', id: 'test', path: from.root })
  const { error } = await paste('copy')
  assert.equal(error, '')
  assert.equal(await fs.readFile(path.join(to.root, 'file copy.md'), 'utf8'), 'two')
  // Seeing a folder once does not let another tab delete its files.
  assert.match((await to.run('delete', [from.sibling])).error, /outside paths/)
  assert.match((await to.run('copy', [from.root])).error, /workspace root/)
  assert.equal((await paste('cut')).error, '')
  await assert.rejects(fs.stat(from.sibling), { code: 'ENOENT' })
})

test('Deleting continues past an item that fails and reports what is left', async (t) => {
  const { root, dir, child, sibling, run } = await fixture(t)
  const last = path.join(root, 'last.md')
  await fs.writeFile(last, 'three')
  const { rm } = fs
  t.mock.method(fs, 'rm', async (file, ...options) => {
    if (file === dir || file === sibling) throw Error('Busy: ' + path.basename(file))
    return rm(file, ...options)
  })
  const result = await run('delete', [dir, child, sibling, last])
  assert.deepEqual(result.done, [last])
  assert.equal(result.error, 'Delete failed for 2 items: Busy: 프로젝트')
  assert.equal(await fs.readFile(child, 'utf8'), 'one')
  await fs.writeFile(last, 'three')
  assert.equal((await run('delete', [sibling, last])).error, 'Busy: file.md')
})

test('Files follows folders on screen, survives their replacement and stops when they close', async (t) => {
  const { root, dir } = await fixture(t)
  const { watchFolder, unwatchFolder } = require('../file-operations.cjs')
  const events = []
  const open = (file, watch) => watchFolder(root, { path: file, watch }, () => events.push(watch))
  const until = async (watch) => {
    for (let n = 0; n < 200 && !events.includes(watch); n++)
      await new Promise((resolve) => setTimeout(resolve, 20))
    assert.ok(events.includes(watch), 'No change reported for ' + watch)
    // FSEvents can deliver one save in several batches.
    await new Promise((resolve) => setTimeout(resolve, 400))
    events.length = 0
  }
  t.after(() => ['root', 'child'].forEach(unwatchFolder))
  await assert.rejects(open(path.dirname(root), 'outside'), /Outside workspace/)
  await open(root, 'root')
  await open(dir, 'child')
  // macOS starts one event stream for all folders shortly after the last one opens.
  await new Promise((resolve) => setTimeout(resolve, 500))
  events.length = 0
  await fs.writeFile(path.join(dir, 'new.md'), '')
  await until('child')
  await fs.rm(path.join(dir, 'new.md'))
  await until('child')
  await fs.rm(dir, { recursive: true })
  await fs.mkdir(dir)
  await until('root')
  await fs.writeFile(path.join(dir, 'again.md'), '')
  await until('child')
  unwatchFolder('child')
  await fs.writeFile(path.join(dir, 'unseen.md'), '')
  await fs.writeFile(path.join(root, 'seen.md'), '')
  await until('root')
  assert.ok(!events.includes('child'))
})
test('An open picture follows saves in place and by replacement, but not its neighbors', async (t) => {
  const { root, dir } = await fixture(t)
  const { watchFile, watchFolder, unwatchFolder } = require('../file-operations.cjs')
  const file = path.join(dir, '그림.svg')
  await fs.writeFile(file, 'one')
  let events = 0
  const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
  const until = async (step) => {
    for (let n = 0; n < 200 && !events; n++) await pause(20)
    assert.ok(events, 'No change reported after ' + step)
    // FSEvents can deliver one save in several batches.
    await pause(400)
    events = 0
  }
  t.after(() => ['picture', 'root'].forEach(unwatchFolder))
  await assert.rejects(watchFile(path.join(dir, 'missing.svg'), 'picture', () => {}), /ENOENT/)
  await watchFile(file, 'picture', () => events++)
  await watchFolder(root, { path: root, watch: 'root' }, () => {})
  await pause(500)
  events = 0
  await fs.writeFile(file, 'two')
  await until('an in-place save')
  await fs.writeFile(file + '.tmp', 'three')
  await fs.rename(file + '.tmp', file)
  await until('a replacing save')
  // The replaced file has a new inode. Watching the file itself would stop here.
  await fs.writeFile(file, 'four')
  await until('a save after the replacement')
  // One burst is one update.
  for (let n = 0; n < 40; n++) await fs.writeFile(file, 'burst ' + n)
  await pause(300)
  assert.ok(events >= 1 && events <= 5, events + ' updates for one burst')
  await until('a burst')
  await fs.writeFile(path.join(dir, 'other.svg'), 'other')
  await pause(500)
  assert.equal(events, 0, 'A neighbor changed')
  await fs.rm(dir, { recursive: true })
  await fs.mkdir(dir)
  await fs.writeFile(file, 'five')
  await until('its folder was replaced')
  unwatchFolder('picture')
  await fs.writeFile(file, 'six')
  await pause(500)
  assert.equal(events, 0, 'Closed preview still notified')
})
