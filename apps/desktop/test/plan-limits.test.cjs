// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const {
  claudeWindows,
  codexWindows,
  codexTokens,
  codex,
  coreLimits,
  geminiTokens,
  planLimits,
  antigravityWindows,
  durationLabel,
  geminiWindows,
} = require('../plan-limits.cjs')

test('Enterprise seat limits survive missing standard windows and disabled extra usage', () => {
  const claude = claudeWindows({
    five_hour: null,
    seven_day: null,
    extra_usage: { utilization: ' ' },
    cinder_cove: { utilization: '85.5' },
    spend: { percent: '54' },
  })
  assert.deepEqual(claude.map((w) => [w.scope, w.used]), [['Cinder cove', 85.5], ['Spend', 54]])
  const seat = {
    limitId: 'codex', limitName: 'Team pool', primary: null, secondary: null,
    individualLimit: { remainingPercent: '40.0', resetsAt: '1788220801' },
  }
  const windows = codexWindows({ result: { rateLimits: seat, rateLimitsByLimitId: { codex: seat } } })
  assert.deepEqual(windows.map((w) => [w.scope, w.used, w.resets]), [['Team pool', 60, 1788220801000]])
})

test('Managed Gemini home contains the .gemini profile', async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'usage-gemini-'))
  t.after(() => fs.rmSync(home, { recursive: true, force: true }))
  const dir = path.join(home, '.gemini/tmp/sample/chats')
  fs.mkdirSync(dir, { recursive: true })
  fs.writeFileSync(path.join(dir, 'session-1.jsonl'), JSON.stringify({
    type: 'gemini', id: 'a', model: 'pro', tokens: { total: 420 }, timestamp: new Date().toISOString(),
  }))
  assert.equal((await geminiTokens({ GEMINI_CLI_HOME: home })).today, 420)
})

test('Claude uses the configured profile and proxy with certificate verification', async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'usage-claude-'))
  t.after(() => fs.rmSync(home, { recursive: true, force: true }))
  const dir = path.join(home, 'managed')
  fs.mkdirSync(dir)
  fs.writeFileSync(path.join(dir, '.credentials.json'), '{"claudeAiOauth":{"accessToken":"fixture"}}')
  const proxy = 'http://proxy.invalid:8080'
  const { Readable } = require('node:stream')
  const get = t.mock.method(require('node:https'), 'get', (url, options, receive) => {
    const res = Readable.from(['{"extra_usage":{"utilization":"54.5"}}'])
    res.statusCode = 200
    receive(res)
    return res
  })
  const env = {
    HOME: home, PATH: home, XDG_STATE_HOME: home, CLAUDE_CONFIG_DIR: dir, HTTPS_PROXY: proxy,
  }
  const { Claude } = await coreLimits(env, { secret: () => null })
  assert.equal(Claude.windows[0].used, 54.5)
  const [url, options] = get.mock.calls[0].arguments
  assert.equal(url, 'https://api.anthropic.com/api/oauth/usage')
  assert.equal(options.agent.options.proxyEnv.HTTPS_PROXY, proxy)
  assert.ok(options.agent.options.ca.length)
  assert.notEqual(options.agent.options.rejectUnauthorized, false)
})

test('Usage finds managed CLIs outside the desktop PATH', { skip: process.platform === 'win32' }, async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'usage-cli-'))
  t.after(() => fs.rmSync(home, { recursive: true, force: true }))
  const put = (file, text) => {
    const target = path.join(home, file)
    fs.mkdirSync(path.dirname(target), { recursive: true })
    fs.writeFileSync(target, text, { mode: 0o755 })
  }
  const env = { HOME: home, GEMINI_CLI_HOME: home, PATH: path.join(home, 'shim') }
  put('shim/codex', '#!/bin/sh\n# flowmux agent wrapper shim\nexit 1')
  for (const dir of ['.local/share/fnm/node-versions/v22.9.0/installation/bin', '.nvm/versions/node/v22.10.0/bin']) {
    put(dir + '/node', '#!/bin/sh\nexec "' + process.execPath + '" "$@"\n')
    put(dir + '/codex', `#!/usr/bin/env node
      require('node:readline').createInterface({input: process.stdin}).on('line', l => {
        const {id} = JSON.parse(l)
        if (id === 1) console.log(JSON.stringify({id,result:{rateLimits:{individualLimit:{remainingPercent:40}}}}))
        if (id === 2) console.log(JSON.stringify({id,error:{code:-32601}}))
      })`)
    const result = await codex(env)
    assert.equal(result.windows[0].used, 60)
    assert.match(result.tokenError, /does not support/)
  }
  put('.local/bin/agy', `#!/bin/sh
    if [ "$1" = --version ]; then echo 'agy 1.1.11'; exit; fi
    echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"daily","window":"daily","remaining_fraction":0.25}]}]}}}'`)
  const plans = await planLimits(env, { secretExists: async () => true, geminiWindows: async () => [] },
    { Claude: {}, Codex: {} })
  assert.equal(plans.Antigravity.windows[0].used, 75)
})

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

test('Gemini quotas come from the /model picker, with UTC resets across midnight', () => {
  const { geminiQuota } = require('../plan-limits.cjs')
  const now = Date.parse('2030-01-01T23:45:45Z')
  const reading =
    'Select Model\n─────\nModel usage\n\nPro         ▬▬▬▬▬▬    75%  Resets: 12:15 AM (30m)\nFlash Lite   ▬▬▬▬▬▬    12%  Resets: 1:45 AM (2h)\n\n(Press Esc to close)\n'
  const windows = geminiQuota(reading, now)
  assert.equal(windows.length, 2)
  assert.equal(windows[0].scope, 'Pro')
  assert.equal(windows[0].used, 75)
  assert.equal(windows[0].resets, Date.parse('2030-01-02T00:15:00Z'))
  assert.equal(windows[1].scope, 'Flash Lite')
  assert.equal(geminiQuota('Gemini response\n 75%', now), undefined)
})

test(
  'the Gemini probe reads the picker in a terminal and reports sign-in',
  { skip: process.platform === 'win32' },
  async () => {
    const { geminiLimits } = require('../plan-limits.cjs')
    const bin = fs.mkdtempSync(path.join(os.tmpdir(), 'gemini-probe-'))
    const script = (body) =>
      fs.writeFileSync(path.join(bin, 'gemini'), '#!/bin/sh\n' + body, { mode: 0o755 })
    const env = { PATH: bin + path.delimiter + '/usr/bin:/bin', HOME: bin }
    script(
      '[ -t 1 ] || exit 3\nstty size\nprintf "Model usage\\n\\nPro  ▬▬  40%%  Resets: 1:00 AM (1h)\\n\\n(Press Esc to close)\\n"\nsleep 30\n',
    )
    const windows = await geminiLimits(env)
    assert.deepEqual(
      windows.map((w) => [w.scope, w.used]),
      [['Pro', 40]],
    )
    script('printf "How would you like to authenticate for this project?\\n"\nsleep 30\n')
    await assert.rejects(geminiLimits(env), /Sign in to an eligible account/)
    script('exit 0\n')
    await assert.rejects(geminiLimits(env), /did not report account quotas/)
  },
)

test('A failed Gemini quota probe runs again only when the user asks', async () => {
  const env = { PATH: path.join(os.tmpdir(), 'flowmux-no-gemini'), HOME: os.tmpdir() }
  const failed = geminiWindows(env, 0)
  await assert.rejects(failed, /not found/)
  assert.equal(geminiWindows(env, 3600000), failed)
  const asked = geminiWindows(env, 3600000, true)
  assert.notEqual(asked, failed)
  await assert.rejects(asked, /not found/)
})

test(
  'Team snapshots match GTK profile keys and exclude credentials, token counts and diagnostics',
  {
    skip: process.platform === 'win32',
  },
  (t) => {
    const { publishTeamUsage } = require('../plan-limits.cjs')
    const { createHash } = require('node:crypto')
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'team-usage-'))
    t.after(() => fs.rmSync(root, { recursive: true, force: true }))
    const profile = fs.realpathSync(root)
    const alias = path.join(root, 'alias')
    fs.symlinkSync(profile, alias)
    const env = { XDG_STATE_HOME: root, CODEX_HOME: alias, CLAUDE_CONFIG_DIR: root }
    const core = {
      at: 1700000000123,
      Claude: { windows: [{ scope: 'Opus', used: 100, resets: 1700001234567 }], today: 42 },
      Codex: { error: 'sensitive detail', tokenError: 'sensitive diagnostic' },
    }
    publishTeamUsage(env, core)
    const dir = path.join(root, 'flowmux', 'team-usage')
    const read = (agent) => {
      const key = createHash('sha256').update(profile).digest('hex')
      const file = path.join(dir, agent + '-' + key + '.json')
      assert.equal(fs.statSync(file).mode & 0o777, 0o600)
      return JSON.parse(fs.readFileSync(file))
    }
    const meta = { schema: 1, collected_at: 1700000000, profile }
    assert.deepEqual(read('claude'), {
      ...meta,
      agent: 'claude',
      windows: [{ scope: 'Opus', used_percent: 100, resets_at: 1700001234 }],
    })
    assert.deepEqual(read('codex'), { ...meta, agent: 'codex', error: 'Usage refresh unavailable' })
    publishTeamUsage(env, { ...core, Claude: core.Codex })
    assert.deepEqual(read('claude'), {
      ...meta,
      agent: 'claude',
      error: 'Usage refresh unavailable',
    })
    assert.equal(fs.readdirSync(dir).length, 2)
  },
)

test('Partial usage failures keep separate successful timestamps until recovery', () => {
  const { lastSuccess } = require('../plan-limits.cjs')
  const at = Date.now()
  const ok = lastSuccess(null, { at, Claude: { windows: [1], today: 4 } })
  const partial = lastSuccess(ok, { at: at + 1, Claude: { error: 'timeout', today: 7 } })
  assert.equal(partial.retry, true)
  assert.equal(partial.Claude.limitsAt, at)
  assert.equal(partial.Claude.tokensAt, at + 1)
  const next = lastSuccess(partial, { at: at + 2, Claude: { windows: [2], tokenError: 'timeout' } })
  assert.equal(next.Claude.today, 7)
  assert.equal(next.Claude.limitsAt, at + 2)
  const signedOut = lastSuccess(next, { at: at + 3, Claude: { error: 'login required' } })
  assert.equal(signedOut.Claude.windows, undefined)
  assert.equal(signedOut.retry, undefined)
})
