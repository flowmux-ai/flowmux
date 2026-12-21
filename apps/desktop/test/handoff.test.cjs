// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const { describe, selection, target, requestedKey } = require('../handoff.cjs')

const agent = {
  instance: 'id',
  epoch: 'host',
  cwd: '/project',
  provider: 'codex',
  label: 'Session',
  state: 'running',
  attachment: {
    key: { instance: 'id', epoch: 'host', lease: 'old-lease', generation: 4 },
    ready: true,
    relay_pid: 52,
  },
}
const destination = { pane: 'pane', workspace: 'workspace' }

test('CLI open accepts only background agents or the exact observed view', () => {
  const background = { ...agent, attachment: null }
  assert.equal(requestedKey([background], agent.instance), selection(background))
  assert.throws(() => requestedKey([agent], agent.instance), /Already displayed/)
  const expected = agent.attachment.key
  assert.equal(requestedKey([agent], agent.instance, expected), selection(agent))
  assert.throws(() => requestedKey([background], agent.instance, expected), /changed/)
  assert.throws(() => requestedKey([agent], 'other', expected), /No such/)
  for (const field of Object.keys(expected))
    assert.throws(
      () => requestedKey([agent], agent.instance, { ...expected, [field]: null }),
      /changed/,
    )
})

test('A selection authorizes only the observed instance, host and exact attachment', () => {
  const key = selection(agent)
  const a = agent.attachment
  for (const updated of [
    { ...agent, instance: 'other' },
    { ...agent, epoch: 'new' },
    { ...agent, state: 'exited' },
    { ...agent, attachment: null },
    { ...agent, attachment: { ...a, key: { ...a.key, lease: 'other' } } },
    { ...agent, attachment: { ...a, key: { ...a.key, generation: 5 } } },
  ])
    assert.throws(() => target([updated], key, destination), /changed/)
  assert.throws(() => target([], key, destination), /changed/)
  assert.throws(
    () => target([{ ...agent, attachment: { ...a, ready: false } }], key, null),
    /attaching/,
  )
  const invalid = {
    ...agent,
    attachment: { ...a, key: { ...a.key, generation: Number.MAX_SAFE_INTEGER + 1 } },
  }
  assert.throws(() => target([invalid], selection(invalid), null), /attaching/)
  assert.throws(() => target([agent], key, { pane: 'pane' }), /local terminal/)
})

test('Hosted session metadata stays separate from renderer input and command arguments', () => {
  const row = describe(agent, { other: 35 })
  assert.equal(row.local, undefined)
  assert.equal(JSON.stringify(row).includes('old-lease'), false)
  assert.equal(describe(agent, { tab: 52 }).local, 'tab')
  const data = target([agent], row.key, {
    ...destination,
    program: 'ignored',
    cwd: '/elsewhere',
    replace: {},
  })
  assert.deepEqual(data, {
    binding: { instance: 'id', epoch: 'host' },
    cwd: '/project',
    label: 'Session',
    destination,
    replace: { lease: 'old-lease', generation: 4 },
  })
  const background = { ...agent, attachment: null }
  assert.equal(describe(background, {}).status, 'Running · Background')
  assert.equal(target([background], selection(background), null).destination, null)
  assert.ok(!target([background], selection(background), null).replace)
  assert.equal(describe({ ...agent, shell: true }, {}).shell, true)
  assert.equal(
    describe({ ...agent, shell: true, presence: { provider: 'codex' } }, {}).shell,
    false,
  )
})

test('Stopping requires the observed lease and explicit force eligibility', () => {
  const { stopTarget } = require('../handoff.cjs')
  const key = selection(agent)
  assert.throws(() => stopTarget([{ ...agent, epoch: 'changed' }], key, false))
  assert.throws(() => stopTarget([agent], key, true))
  const stopping = { ...agent, state: 'stopping', force: true }
  assert.equal(describe(stopping, {}).ready, false)
  assert.deepEqual(stopTarget([stopping], key, true), {
    type: 'stop', binding: { instance: 'id', epoch: 'host' }, force: true,
  })
})
