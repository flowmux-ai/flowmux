// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const os = require('node:os')
const fixture = require('./chat-fixture.cjs')
const { chatCatalog } = require('../chat-catalog.cjs')

test('Add Chat lists the models each agent reports, as GTK read_catalog does', async () => {
  const codex = await chatCatalog('codex', os.tmpdir(), fixture)
  // Hidden models stay out; every page is read.
  assert.deepEqual(
    codex.models.map((m) => [m.id, m.label, m.default, m.efforts]),
    [
      ['gpt-test', 'GPT Test', true, ['low', 'high']],
      ['gpt-mini', 'GPT Mini', false, []],
    ],
  )
  const claude = await chatCatalog('claude', os.tmpdir(), fixture)
  assert.deepEqual(
    claude.models.map((m) => [m.id, m.default, m.efforts]),
    [
      ['default', true, ['low', 'max']],
      ['haiku', false, []],
    ],
  )
  assert.deepEqual(await chatCatalog('gemini', os.tmpdir(), fixture), { models: [] })
})

test('A silent agent ends the catalog read', async () => {
  const { spawn } = require('node:child_process')
  const silent = () => spawn(process.execPath, ['-e', 'setTimeout(()=>{},5000)'])
  await assert.rejects(chatCatalog('codex', os.tmpdir(), silent, 200), /did not report/)
})
