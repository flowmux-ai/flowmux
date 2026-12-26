// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const { EventEmitter } = require('node:events')
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const downloads = require('../downloads.cjs')

function fixture(directory) {
  const latest = { rows: [], opened: [], revealed: [] }
  const manager = downloads(
    (rows) => (latest.rows = rows),
    {
      openPath: async (file) => {
        latest.opened.push(file)
        return ''
      },
      showItemInFolder: (file) => {
        latest.revealed.push(file)
      },
    },
    null,
    directory,
  )
  function add(file = __filename) {
    const item = Object.assign(new EventEmitter(), {
      getFilename: () => path.basename(file),
      getTotalBytes: () => 0,
      getReceivedBytes: () => 0,
      getSavePath: () => file,
      setSavePath: (newFile) => {
        file = newFile
      },
      cancelled: 0,
      cancel() {
        this.cancelled++
      },
      done(state = 'completed') {
        this.emit('done', null, state)
      },
    })
    manager.add(item)
    return item
  }
  return { ...manager, latest, add }
}

test('Browser downloads only open finished rows in the originating tab and tolerate missing files', async () => {
  const a = fixture(),
    b = fixture()
  const item = a.add()
  assert.equal(a.latest.rows[0].progress, null)
  await a.act('open', 1)
  assert.deepEqual(a.latest.opened, [])
  item.done()
  await b.act('open', 1)
  await a.act('open', __filename)
  assert.deepEqual(a.latest.opened, [])
  assert.deepEqual(b.latest.opened, [])
  await a.act('open', 1)
  await a.act('reveal', 1)
  assert.deepEqual(a.latest.opened, [__filename])
  assert.deepEqual(a.latest.revealed, [__filename])
  assert.ok(!('file' in a.latest.rows[0]))
  a.add(__filename + '.missing').done()
  await a.act('reveal', 2)
  assert.equal(a.latest.rows[1].status, 'File not found')
  assert.deepEqual(a.latest.revealed, [__filename])
})
test('Cancelling wins a completion race, interruptions stay failed and active downloads survive clear', async () => {
  const { latest, add, act, close } = fixture()
  const a = add(),
    b = add(),
    c = add()
  await act('cancel', 1)
  await act('cancel', 1)
  await act('remove', 1)
  await act('clear')
  assert.equal(a.cancelled, 1)
  assert.equal(latest.rows.length, 3)
  a.done()
  b.done('interrupted')
  b.done()
  assert.deepEqual(
    latest.rows.map((x) => x.status),
    ['Cancelled', 'Failed: interrupted', ''],
  )
  await act('clear')
  assert.equal(latest.rows.length, 1)
  close()
  assert.equal(c.cancelled, 1)
  c.done('cancelled')
  assert.equal(latest.rows.length, 1)
})
test('Trimming completed downloads to 50 rows never discards a pending item', () => {
  const { latest, add } = fixture()
  const pending = add()
  for (let i = 0; i < 70; i++) add().done()
  assert.equal(latest.rows.length, 50)
  assert.equal(latest.rows[0].id, 1)
  assert.equal(latest.rows[1].id, 23)
  pending.done()
  add().done()
  assert.equal(latest.rows.length, 50)
  assert.equal(latest.rows[0].id, 23)
})

test('Two tabs can finish the same name concurrently without replacing a new file', async (t) => {
  const dir = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-download-')))
  t.after(() => fs.rm(dir, { recursive: true, force: true }))
  const a = fixture(),
    b = fixture()
  const choose = { op: 'directory', path: dir }
  await assert.rejects(
    a.control({ op: 'directory', path: '.' }, () => true),
    /absolute/,
  )
  await assert.rejects(
    a.control(choose, () => false),
    /changed/,
  )
  assert.equal((await a.control({ op: 'list' })).directory, null)
  for (const tab of [a, b]) await tab.control(choose, () => true)
  const first = a.add('report.txt'),
    second = b.add('report.txt')
  for (const item of [first, second]) assert.equal(path.dirname(item.getSavePath()), dir)
  await fs.writeFile(first.getSavePath(), 'one')
  await fs.writeFile(second.getSavePath(), 'two')
  await fs.writeFile(path.join(dir, 'report.txt'), 'original')
  first.done()
  second.done()
  for (let n = 0; n < 100 && (!a.complete(1) || !b.complete(1)); n++)
    await new Promise((resolve) => setTimeout(resolve, 10))
  for (const [tab, body] of [
    [a, 'one'],
    [b, 'two'],
  ]) {
    assert.equal(tab.complete(1), true)
    const row = (await tab.control({ op: 'list' })).downloads[0]
    assert.equal(await fs.readFile(row.path, 'utf8'), body)
    assert.ok(!('path' in tab.latest.rows[0]))
  }
  assert.equal(await fs.readFile(path.join(dir, 'report.txt'), 'utf8'), 'original')
  assert.deepEqual((await fs.readdir(dir)).sort(), [
    'report (1).txt',
    'report (2).txt',
    'report.txt',
  ])
})
test('The suggested name cannot escape the selected directory or use Windows devices or streams', async () => {
  const tab = fixture()
  await tab.control({ op: 'directory', path: os.tmpdir() }, () => true)
  for (const [input, expected] of [
    ['..\\..\\report.txt', 'report.txt'],
    ['COM1.txt', 'download'],
    ['name:stream', 'name_stream'],
    ['..', 'download'],
  ]) {
    tab.add(input)
    assert.equal(tab.latest.rows.at(-1).name, expected)
  }
  tab.close()
})

test('Without a chosen directory, downloads save to Downloads as name (1) without asking', async (t) => {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-download-')))
  t.after(() => fs.rm(root, { recursive: true, force: true }))
  const dir = path.join(root, 'Downloads')
  const tab = fixture(dir)
  assert.equal((await tab.control({ op: 'list' })).directory, dir)
  for (const body of ['one', 'two']) {
    const item = tab.add('report.txt')
    assert.equal(path.dirname(item.getSavePath()), dir)
    await fs.writeFile(item.getSavePath(), body)
    item.done()
  }
  for (let n = 0; n < 100 && (!tab.complete(1) || !tab.complete(2)); n++)
    await new Promise((resolve) => setTimeout(resolve, 10))
  assert.deepEqual((await fs.readdir(dir)).sort(), ['report (1).txt', 'report.txt'])
  // Windows may publish the second transfer first. Both IDs must report
  // the file that actually contains their own bytes.
  const { downloads } = await tab.control({ op: 'list' })
  for (const [index, body] of ['one', 'two'].entries()) {
    assert.equal(tab.complete(index + 1), true)
    assert.equal(await fs.readFile(downloads[index].path, 'utf8'), body)
  }
})

test('A missing Downloads folder falls back to the home folder', () => {
  const app = (downloads) => ({
    getPath(name) {
      if (name === 'home') return path.join(path.sep, 'home')
      if (!downloads) throw Error("Failed to get 'downloads' path")
      return downloads
    },
  })
  assert.equal(downloads.folder(app('/data/Downloads')), '/data/Downloads')
  assert.equal(downloads.folder(app()), path.join(path.sep, 'home', 'Downloads'))
})
