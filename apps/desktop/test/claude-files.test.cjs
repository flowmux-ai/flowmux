// SPDX-License-Identifier: GPL-3.0-or-later
require('./fixture-path.cjs')
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const os = require('node:os')
const { rewindFiles } = require('../claude-files.cjs')
const { profile } = require('../profile.cjs')
const fixture = require('./chat-fixture.cjs')
const sessionId = 'aaaa0000-aaaa-4444-8888-dddddddddddd'
const filesFrom = 'bbaa0000-aaaa-4444-8888-dddddddddddd'
function setup(t) {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-rewind-'))
  t.after(() => fs.rmSync(cwd, { recursive: true, force: true }))
  return { cwd, sessionId, provider: 'claude' }
}
test('Claude rewind requires a matching backup, a preview and explicit confirmation', async (t) => {
  const session = setup(t)
  const file = path.join(session.cwd, 'rewind-example.txt')
  fs.writeFileSync(file, 'edited')
  let mode = ''
  const spawn = (name, args, opts) =>
    fixture(name, args, {
      ...opts,
      env: { ...opts.env, FLOWMUX_DESKTOP_PROFILE: session.cwd, FLOWMUX_TEST_REWIND: mode },
    })
  await assert.rejects(rewindFiles(session, 'invalid', assert.fail, spawn), /Invalid/)
  await assert.rejects(rewindFiles(session, sessionId, assert.fail, spawn), /no saved copy/)
  const decide = (confirm) => (files) => {
    assert.deepEqual(files, ['rewind-example.txt'])
    assert.equal(fs.readFileSync(file, 'utf8'), 'edited')
    return confirm
  }
  assert.equal(await rewindFiles(session, filesFrom, decide(false), spawn), false)
  assert.equal(await rewindFiles(session, filesFrom, decide(true), spawn), true)
  assert.equal(fs.readFileSync(file, 'utf8'), 'original')
  mode = 'partial'
  await assert.rejects(
    rewindFiles(session, filesFrom, () => true, spawn),
    /restore every file/,
  )
})
test('Claude backup belongs only to the original session after reopening a fork', (t) => {
  const session = setup(t)
  const p = profile(session.cwd, true, {})
  p.remember(session, { prompt: 'original', answer: 'saved', checkpoint: 'turn', filesFrom })
  p.remember(
    { ...session, sessionId: 'branch', parentId: sessionId },
    undefined,
    p.transcript(sessionId),
  )
  const next = profile(session.cwd, true, {})
  assert.equal(next.rewind(sessionId, 'turn').filesFrom, filesFrom)
  assert.equal(next.rewind('branch', 'turn').filesFrom, undefined)
})
