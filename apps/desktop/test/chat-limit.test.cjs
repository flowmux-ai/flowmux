// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { codexLimit, claudeLimit, notice, afterReset } = require('../chat-limit.cjs')

test('Chat limits match native percentage and reset units, including expired notices', () => {
  const now = 1800000000000
  const high = claudeLimit({ status: 'allowed', utilization: 0.97, resetsAt: now / 1000 })
  assert.deepEqual(high, codexLimit({ primary: { usedPercent: 97, resetsAt: now } }))
  assert.match(notice(high, now - 10000), /^97% .*resets/)
  assert.equal(notice(high, now), '')
  assert.equal(notice(claudeLimit({ utilization: 89 })), '')
  assert.equal(
    notice(codexLimit({ primary: { usedPercent: 90 } })),
    '90% of the usage limit is used.',
  )
  assert.equal(notice(claudeLimit({ status: 'rejected' })), 'The usage limit is reached.')
  assert.equal(
    notice(codexLimit({ rateLimitReachedType: 'weekly' })),
    'The usage limit is reached.',
  )
  assert.equal(notice(codexLimit({})), '')
})
test('A scheduled continuation is cancelable and fires once five seconds after even a distant reset', (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 1000 })
  let count = 0
  const cancel = afterReset(2000, () => count++)
  cancel()
  afterReset(3000000000, () => count++)
  t.mock.timers.tick(2147483647)
  t.mock.timers.tick(3000004999 - Date.now())
  assert.equal(count, 0)
  t.mock.timers.tick(1)
  t.mock.timers.tick(10000)
  assert.equal(count, 1)
})
