// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const {
  claudeWindows,
  codexWindows,
  codexTokens,
  antigravityWindows,
  durationLabel,
} = require('../plan-limits.cjs')

test('Claude limits keep scoped and enterprise windows without duplicates', () => {
  const windows = claudeWindows({
    five_hour: { utilization: 10, resets_at: '2026-12-13T10:00:00Z' },
    seven_day: { utilization: 20 },
    seven_day_opus: { utilization: 30 },
    extra_usage: { utilization: 5 },
    spend: { percent: 5 },
    disabled: { utilization: null },
    fable_weekly: { utilization: 40 },
    limits: [
      { kind: 'session', group: 'session', utilization: 11 },
      { kind: 'weekly_scoped', scope: { model: { display_name: 'Fable' } }, utilization: 41 },
      { kind: 'weekly_scoped', group: 'design', utilization: 50 },
    ],
  })
  assert.deepEqual(
    windows.map((w) => [w.id, w.label, w.scope, w.used]),
    [
      ['top:five_hour', '5 hours', undefined, 10],
      ['top:seven_day', 'Weekly', undefined, 20],
      ['top:seven_day_opus', 'Weekly', 'Opus', 30],
      ['top:extra_usage', 'Usage limit', 'Extra usage', 5],
      ['top:seven_day_fable', 'Weekly', 'Fable', 41],
      ['limits:[null,"weekly_scoped","design",null]', 'Weekly', 'Design', 50],
    ],
  )
  assert.equal(windows[0].resets, Date.parse('2026-12-13T10:00:00Z'))
  assert.throws(() => claudeWindows([]), /invalid/)
})

test('Codex limits read every limit ID, seat allowances and login errors', () => {
  const root = {
    limitId: 'codex',
    primary: { usedPercent: 40, windowDurationMins: 300, resetsAt: 1 },
  }
  const windows = codexWindows({
    id: 1,
    result: {
      rateLimits: root,
      rateLimitsByLimitId: {
        codex: root,
        other: {
          limitName: 'GPT-5 Pro',
          secondary: { usedPercent: '7', windowDurationMins: 10080 },
        },
        seat: { primary: null, individualLimit: { remainingPercent: 75 } },
      },
    },
  })
  assert.deepEqual(
    windows.map((w) => [w.id, w.label, w.scope, w.used, w.resets]),
    [
      ['codex:primary', '5 hours', undefined, 40, 1000],
      ['other:secondary', 'Weekly', 'GPT-5 Pro', 7, undefined],
      ['seat:individualLimit', 'Usage limit', 'seat', 25, undefined],
    ],
  )
  assert.throws(
    () => codexWindows({ id: 1, error: { code: -32000, message: 'Not logged in' } }),
    /Codex login/,
  )
  assert.throws(
    () => codexWindows({ id: 1, error: { code: -32601, message: 'Method not found' } }),
    /Update Codex/,
  )
})

test('Duration labels match GTK', () => {
  assert.deepEqual([300, 10080, 4320, 90, 1440, 60, 1, 0, undefined].map(durationLabel), [
    '5 hours',
    'Weekly',
    '3 days',
    '90 minutes',
    '1 day',
    '1 hour',
    '1 minute',
    '0 minutes',
    'Usage limit',
  ])
})

test('Codex token totals and Antigravity quotas follow GTK', () => {
  const day = '2026-12-13'
  assert.deepEqual(
    codexTokens(
      {
        id: 2,
        result: {
          summary: { lifetimeTokens: 9 },
          dailyUsageBuckets: [
            { startDate: '2026-12-12', tokens: 1 },
            { startDate: day, tokens: 5 },
          ],
        },
      },
      day,
    ),
    { today: 5, lifetime: 9 },
  )
  assert.deepEqual(codexTokens({ id: 2, result: {} }, day), {
    today: undefined,
    lifetime: undefined,
  })
  assert.throws(() => codexTokens({ id: 2, result: { dailyUsageBuckets: {} } }, day), /invalid/)
  const output =
    'startup log\n' +
    JSON.stringify({
      status: 'SUCCESS',
      command: {
        name: 'usage',
        data: {
          groups: [
            {
              name: 'Gemini Models',
              buckets: [
                {
                  id: 'gemini-weekly',
                  window: 'weekly',
                  remaining_fraction: 0.25,
                  reset_time: '2030-01-02T03:00:00Z',
                },
                { id: 'gemini-5h', window: '5h', remaining_fraction: 1, disabled: true },
              ],
            },
            {
              name: 'Claude and GPT models',
              buckets: [
                {
                  id: '3p-weekly',
                  window: 'weekly',
                  remaining_fraction: 0,
                  reset_time: '1970-01-01T00:00:00Z',
                },
              ],
            },
          ],
        },
      },
    })
  const windows = antigravityWindows(output)
  assert.deepEqual(
    windows.map((w) => [w.id, w.label, w.scope, w.used, !!w.resets]),
    [
      ['gemini-weekly', 'Weekly', 'Gemini Models', 75, true],
      ['3p-weekly', 'Weekly', 'Claude and GPT models', 100, false],
    ],
  )
  assert.throws(
    () => antigravityWindows(JSON.stringify({ status: 'ERROR', error: 'oauth2: invalid_grant' })),
    /Sign in/,
  )
  assert.throws(
    () =>
      antigravityWindows(JSON.stringify({ status: 'SUCCESS', response: 'usage', num_turns: 1 })),
    /did not run \/usage/,
  )
})
