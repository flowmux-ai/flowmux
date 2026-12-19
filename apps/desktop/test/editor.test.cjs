// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const { randomUUID } = require('node:crypto')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { setTimeout: wait } = require('node:timers/promises')
const editors = require('../editor.cjs')

function fixture(t, initial) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-editor-test-'))
  const root = path.join(dir, 'workspace')
  const profile = path.join(dir, 'profile')
  const file = path.join(root, 'src', '문서.md')
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.mkdirSync(profile)
  fs.writeFileSync(file, initial)
  const id = randomUUID()
  const session = { active_file: file, open_files: [{ path: file }] }
  const tabs = new Map([[id, { id, kind: { type: 'editor', workspace_root: root, session } }]])
  const events = []
  const worker = editors(
    profile,
    tabs,
    (e) => events.push(e),
    (e) => Object.assign(session, e.session),
  )
  t.after(() => {
    worker.stop()
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5 })
  })
  const send = (action, extra = {}) => worker.handle({ id, epoch: 1, action, ...extra })
  async function until(predicate) {
    for (let i = 0; i < 200; ++i) {
      const index = events.findIndex(predicate)
      if (index !== -1) return events.splice(index, 1)[0]
      await wait(20)
    }
    assert.fail('Missing editor event ' + String(predicate) + ' received ' + JSON.stringify(events))
  }
  send('mount')
  return {
    file,
    warning: () => until((e) => e.warning),
    message: async (type) => (await until((e) => e.messages?.[0].type === type)).messages[0],
    emit: (type, params, epoch = 1) =>
      send('message', {
        epoch,
        raw: JSON.stringify({ protocolVersion: 1, surfaceId: id, type, ...params }),
      }),
    finish: (choice) => {
      const request = randomUUID()
      send('finish', { request, choice })
      return until((e) => e.request === request)
    },
  }
}

test('native editor searches unsaved buffers, preserves BOM and CRLF and refuses concurrent overwrites', async (t) => {
  const { file, message, emit, finish, warning } = fixture(t, '\ufeff# Hello\r\n')
  const [doc] = (await message('initialize_editor')).documents
  assert.equal(doc.content, '# Hello\n')
  assert.equal(doc.relativePath, 'src/문서.md')
  const edit = (n, content, epoch) =>
    emit(
      'document_changed',
      { documentId: doc.id, documentVersion: doc.version + n - 1, changeSequence: n, content },
      epoch,
    )
  edit(1, 'stale', 0)
  edit(1, '# Saved\n')
  await message('document_change_applied')
  emit('workspace_search_requested', {
    requestId: 'search-1',
    query: 'Saved',
    options: {
      caseSensitive: false,
      wholeWord: false,
      useRegex: false,
      include: [],
      exclude: [],
      maxResults: 50,
      maxFileBytes: 1024,
    },
  })
  const result = await message('workspace_search_completed')
  assert.deepEqual(
    result.result.matches.map((m) => m.path),
    ['src/문서.md'],
  )
  assert.equal(fs.readFileSync(file, 'utf8'), '\ufeff# Hello\r\n')
  assert.equal((await finish('check')).dirty, true)
  assert.equal((await finish('save')).dirty, false)
  assert.equal(fs.readFileSync(file, 'utf8'), '\ufeff# Saved\r\n')
  const saved = (await message('replace_document')).document
  emit('search_result_open_requested', { path: '../outside', line: 0, column: 0, length: 1 })
  await warning()
  emit('document_changed', {
    documentId: saved.id,
    documentVersion: saved.version,
    changeSequence: 2,
    content: 'Local',
  })
  await message('document_change_applied')
  fs.writeFileSync(file, 'External')
  const conflict = await finish('save')
  assert.ok(conflict.warning)
  assert.equal(conflict.dirty, true)
  assert.equal((await finish('discard')).dirty, false)
  assert.equal(fs.readFileSync(file, 'utf8'), 'External')
})
test('failed editor initialization replies to close requests', async (t) => {
  const { warning, finish } = fixture(t, Buffer.from([0xff, 0x00, 0xff]))
  await warning()
  assert.match((await finish('check')).warning, /not mounted/)
})
