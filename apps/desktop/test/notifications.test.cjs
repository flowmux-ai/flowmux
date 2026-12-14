// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { kinds, level, suppressed, osc99 } = require('../notifications.cjs')

test('Levels follow the GTK infer_level wording and map to inbox filters', () => {
  assert.equal(level('Build complete'), 'info')
  assert.equal(level('Tests FAILED'), 'error')
  assert.equal(level('Claude is waiting for your input'), 'needs_input')
  assert.equal(level('Codex · needs approval'), 'needs_input')
  for (const name of ['info', 'turn_completed', 'needs_input', 'error']) assert.ok(kinds[name])
  assert.equal(kinds.needs_input, 'Input request')
})

test('A focused source hides only notifications that do not need the user', () => {
  assert.equal(suppressed('info', true), true)
  assert.equal(suppressed('turn_completed', true), true)
  assert.equal(suppressed('needs_input', true), false)
  assert.equal(suppressed('error', true), false)
  assert.equal(suppressed('info', false), false)
})

test('OSC 99 drops its option field', () => {
  assert.equal(osc99('urgency=critical;Claude is waiting'), 'Claude is waiting')
  assert.equal(osc99(';done'), 'done')
  assert.equal(osc99('done'), 'done')
})
