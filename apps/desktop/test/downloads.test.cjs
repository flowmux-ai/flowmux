// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const { EventEmitter } = require('node:events')
const path = require('node:path')
const downloads = require('../downloads.cjs')

function fixture() {
  const latest = { rows: [], opened: [], revealed: [] }
  const manager = downloads((rows) => (latest.rows = rows), {
    openPath: async (file) => {
      latest.opened.push(file)
      return ''
    },
    showItemInFolder: (file) => {
      latest.revealed.push(file)
    },
  })
  function add(file = __filename) {
    const item = Object.assign(new EventEmitter(), {
      getFilename: () => path.basename(file),
      getTotalBytes: () => 0,
      getReceivedBytes: () => 0,
      getSavePath: () => file,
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
