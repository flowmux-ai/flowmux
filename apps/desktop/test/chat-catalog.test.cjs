// SPDX-License-Identifier: GPL-3.0-or-later
require('./fixture-path.cjs')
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
  // Codex's service tiers follow Standard; config/read makes its effort and tier current.
  assert.deepEqual(
    codex.models[0].speeds.map((s) => [s.id, s.label]),
    [
      ['default', 'Standard'],
      ['priority', 'Fast'],
    ],
  )
  assert.deepEqual([codex.models[0].effort, codex.models[0].speed], ['low', 'priority'])
  assert.deepEqual(codex.models[1].speeds, [])
  const claude = await chatCatalog('claude', os.tmpdir(), fixture)
  assert.deepEqual(
    claude.models.map((m) => [m.id, m.default, m.efforts, m.effort]),
    [
      ['default', true, ['low', 'max'], 'max'],
      ['haiku', false, [], 'max'],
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
  assert.equal(parsed.effort, 'low')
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

test('Add Chat keeps the last folder warm and shares a running read, as GTK does', async () => {
  const { catalogCache } = require('../chat-catalog.cjs')
  const reads = []
  let fail = false
  const cache = catalogCache(async (provider, cwd) => {
    reads.push(provider + ' ' + cwd)
    if (fail) throw Error('offline')
    return { models: [{ id: provider }] }
  })
  assert.equal(cache.peek('codex', '/a'), null)
  const [first, second] = await Promise.all([
    cache.probe('codex', '/a'),
    cache.probe('codex', '/a'),
  ])
  assert.equal(first, second)
  assert.deepEqual(reads, ['codex /a'])
  assert.deepEqual(cache.peek('codex', '/a'), { models: [{ id: 'codex' }] })
  await new Promise((resolve) => setTimeout(resolve, 5))
  const since = Date.now()
  await cache.warm('/a', ['codex', 'claude'], since)
  // Codex was read before `since`, so it is read again; Claude is new.
  assert.deepEqual(reads, ['codex /a', 'codex /a', 'claude /a'])
  await cache.warm('/a', ['codex', 'claude'], since)
  assert.equal(reads.length, 3)
  // A failed read keeps nothing; looking at another folder keeps this one's.
  fail = true
  await assert.rejects(cache.probe('claude', '/a'), /offline/)
  assert.equal(cache.peek('claude', '/a'), null)
  assert.equal(cache.peek('codex', '/b'), null)
  assert.deepEqual(cache.peek('codex', '/a'), { models: [{ id: 'codex' }] })
  // Reading another folder starts it empty.
  await assert.rejects(cache.probe('codex', '/b'), /offline/)
  assert.equal(cache.peek('codex', '/a'), null)
})

test('Codex config names its model and tier as GTK apply_config reads them', () => {
  const { codexModels, codexConfig } = require('../chat-catalog.cjs')
  const models = codexModels([
    {
      data: [
        { model: 'a', isDefault: true, supportedReasoningEfforts: [{ reasoningEffort: 'low' }] },
        {
          model: 'b',
          serviceTiers: [{ id: 'priority', name: 'Fast' }],
          defaultServiceTier: 'priority',
        },
      ],
    },
  ])
  assert.equal(models[1].speed, 'priority')
  codexConfig(models, { model: 'b', model_reasoning_effort: 'xhigh', service_tier: 'default' })
  assert.deepEqual(
    models.map((m) => [m.id, m.default, m.effort, m.speed]),
    [
      ['a', false, null, null],
      ['b', true, null, 'default'],
    ],
  )
  // A model the config names but the list lacks leaves the default alone.
  codexConfig(models, { model: 'gone' })
  assert.equal(models[1].default, true)
})
test('Claude without its settings offers no reasoning levels, as GTK boot does', async () => {
  const { spawn } = require('node:child_process')
  // Answers initialize with levels but never answers get_settings.
  const script = `require('node:readline').createInterface({input:process.stdin}).on('line',l=>{
    const e=JSON.parse(l); if(e.request?.subtype==='initialize') console.log(JSON.stringify({type:'control_response',
    response:{request_id:e.request_id,subtype:'success',response:{models:[{value:'default',supportedEffortLevels:['low']}]}}}))})`
  const quiet = () => spawn(process.execPath, ['-e', script])
  const claude = await chatCatalog('claude', os.tmpdir(), quiet)
  assert.deepEqual(claude.models[0].efforts, [])
})
test('A queued message steers only a turn with the same access and speed', () => {
  const { compatible } = require('../steer.cjs')
  const active = { model: 'm', effort: 'low', access: 'workspace', speed: '' }
  assert.ok(compatible(active, { prompt: 'x', model: 'm', effort: 'low', access: 'workspace' }))
  assert.ok(!compatible(active, { prompt: 'x', model: 'm', effort: 'low', access: 'full-access' }))
  assert.ok(
    !compatible(active, {
      prompt: 'x',
      model: 'm',
      effort: 'low',
      access: 'workspace',
      speed: 'priority',
    }),
  )
})

test('Antigravity roles use only advertised models and matching effort variants', () => {
  const { acpCatalog, checkedRoles } = require('../chat-catalog.cjs')
  const choices = [
    ['gemini-4-neon', 'Gemini 4 Neon'],
    ['gemini-4-carbon', 'Gemini 4 Carbon'],
    ['gemini-pro-orchestrator', 'Orchestrator (Carbon)'],
    ['gemini-pro-orchestrator-neon', 'Orchestrator (Neon)'],
  ].map(([value, name]) => ({ value, name }))
  const result = {
    configOptions: [{ id: 'model', category: 'model', options: choices }],
    models: {
      availableModels: [
        'Gemini 4 Neon (High)',
        'Gemini 4 Neon (Low)',
        'Gemini 4 Carbon (High)',
      ].map((name) => ({ name })),
    },
  }
  const catalog = acpCatalog(result, 'agy')
  const roles = { planner: 'Gemini 4 Carbon (High)', executor: 'Gemini 4 Neon (Low)' }
  const id = 'gemini-pro-orchestrator'
  assert.deepEqual(checkedRoles(catalog, id, roles), roles)
  assert.throws(() => checkedRoles(catalog, id + '-neon', roles))
  assert.throws(() => checkedRoles(catalog, id, { ...roles, executor: roles.planner }))
  assert.throws(() => checkedRoles(catalog, id, { ...roles, executor: 'Gemini 4 Neon (Extreme)' }))
  assert.equal(acpCatalog(result, 'gemini').orchestrator, undefined)
  assert.equal(acpCatalog({ configOptions: result.configOptions }, 'agy').orchestrator, undefined)
  assert.deepEqual(
    require('../chat.cjs').argumentsFor('agy', null, { model: id, orchestrator: roles }),
    ['--settings', JSON.stringify({ orchestrator: roles }), 'acp'],
  )
})
