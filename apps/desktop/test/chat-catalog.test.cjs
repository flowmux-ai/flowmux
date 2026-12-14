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
  await assert.rejects(chatCatalog('sh', os.tmpdir(), fixture), /Unknown chat agent/)
})

test('A silent agent ends the catalog read', async () => {
  const { spawn } = require('node:child_process')
  const silent = () => spawn(process.execPath, ['-e', 'setTimeout(()=>{},5000)'])
  await assert.rejects(chatCatalog('codex', os.tmpdir(), silent, 200), /did not report/)
})

test('ACP agents report models, modes and levels in session/new, as GTK acp.rs reads them', async () => {
  const { acpCatalog } = require('../chat-catalog.cjs')
  const agy = await chatCatalog('agy', os.tmpdir(), fixture)
  assert.deepEqual(
    agy.models.map((m) => [m.id, m.label, m.default]),
    [
      ['m1', 'M1', true],
      ['m2', 'M2', false],
    ],
  )
  // Antigravity without modes gets GTK's Default and its own Full Access.
  assert.equal(agy.access.current, 'default')
  assert.deepEqual(
    agy.access.choices.map((c) => [c.id, c.elevated]),
    [
      ['default', false],
      ['full-access', true],
    ],
  )
  const gemini = await chatCatalog('gemini', os.tmpdir(), fixture)
  assert.deepEqual(gemini.access.choices, [])
  const codex = await chatCatalog('codex', os.tmpdir(), fixture)
  assert.equal(codex.access.current, 'workspace')
  // configOptions win; groups are flattened; older fields fill the gaps.
  const parsed = acpCatalog(
    {
      configOptions: [
        {
          id: 'effort',
          category: 'thought_level',
          currentValue: 'low',
          options: [{ group: 'all', options: [{ value: 'low' }, { value: 'high' }] }],
        },
      ],
      models: {
        currentModelId: 'b',
        availableModels: [{ modelId: 'a' }, { modelId: 'b', name: 'B' }],
      },
      modes: {
        currentModeId: 'ask',
        availableModes: [{ id: 'ask' }, { id: 'yolo', name: 'YOLO' }],
      },
    },
    'opencode',
  )
  assert.deepEqual(parsed.efforts, ['low', 'high'])
  assert.deepEqual(
    parsed.models.map((m) => [m.id, m.label, m.default]),
    [
      ['a', 'a', false],
      ['b', 'B', true],
    ],
  )
  assert.deepEqual(
    parsed.access.choices.map((c) => [c.id, c.elevated]),
    [
      ['ask', false],
      ['yolo', true],
    ],
  )
})

test("Antigravity's Full Access starts it with its skip-permissions flag", () => {
  const { argumentsFor } = require('../chat.cjs')
  assert.deepEqual(argumentsFor('agy', null, { access: 'full-access' }), [
    'acp',
    '--dangerously-skip-permissions',
  ])
  assert.deepEqual(argumentsFor('agy', null, { access: 'default' }), ['acp'])
  assert.deepEqual(argumentsFor('gemini', null, { access: 'yolo', acpArgs: ['--acp'] }), ['--acp'])
  assert.throws(() => argumentsFor('agy', null, { access: 'bad mode' }), /Invalid access/)
})
