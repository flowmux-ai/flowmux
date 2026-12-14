// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { chatDirectory } = require('../chat-directory.cjs')

test('Add Chat resolves paths from the source pane, as GTK does', async (t) => {
  const root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-chat-dir-')))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const sub = path.join(root, '한글 folder')
  fs.mkdirSync(sub)
  fs.writeFileSync(path.join(root, 'file'), '')
  assert.equal(await chatDirectory('한글 folder', root), sub)
  assert.equal(await chatDirectory(sub, root), sub)
  assert.equal(await chatDirectory(root, root), root)
  assert.equal(await chatDirectory('missing', root), null)
  assert.equal(await chatDirectory('file', root), null)
  assert.equal(await chatDirectory('', root), null)
  // A leading tilde is the home folder, not a folder of that name in the pane's.
  assert.equal(await chatDirectory('~', root, sub), sub)
  assert.equal(await chatDirectory('~/', root, root), root)
  // New Chat from the creation menu starts at the home folder.
  assert.equal(await chatDirectory('~', '~', sub), sub)
})
