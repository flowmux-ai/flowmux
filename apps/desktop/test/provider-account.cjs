// SPDX-License-Identifier: GPL-3.0-or-later
// Only --use-paid-accounts submits prompts. Neither mode belongs in CI.
const { chat } = require('../chat.cjs')
const { profile } = require('../profile.cjs')
const assert = require('node:assert/strict')
const mode = process.argv[2]
if (process.env.CI || !['--check-login', '--use-paid-accounts'].includes(mode)) {
  console.error(
    'Use --check-login or --use-paid-accounts outside CI. Only the latter sends prompts.',
  )
  process.exit(2)
}
// Use CLI login state, without inheriting API keys or an active Flowmux session.
const env = Object.fromEntries(
  Object.entries(process.env).filter(([key]) =>
    /^(HOME|USER|LOGNAME|PATH|SHELL|TERM|LANG|TMPDIR|TEMP|TMP|SYSTEMROOT|USERPROFILE|LOCALAPPDATA|APPDATA|PATHEXT)$/i.test(
      key,
    ),
  ),
)
const { spawn } = require('child_process')
const { randomUUID } = require('crypto')
const fs = require('fs'),
  path = require('path')
async function check(provider) {
  const cwd = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-paid-'))
  const marker = 'FM' + randomUUID().slice(0, 8)
  const dir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-usage-'))
  const expected = { input: 0, output: 0, cost: 0, missing: 0 }
  let owner
  async function turn(text, resume) {
    const desktop = profile(dir, true, {})
    let completed,
      session,
      answer,
      usage,
      stream = false
    const done = Promise.withResolvers()
    const worker = chat(
      (e) => {
        if (e.sessionId) session = e.sessionId
        if (e.delta) stream = true
        if (e.turn) {
          answer = e.turn.answer
          completed = { ...e.turn, stats: e.stats }
          if (!e.stats.owner || (owner && e.stats.owner !== owner))
            done.reject(Error('Missing or changed account'))
          owner = e.stats.owner
        }
        if (e.usage) usage = e.usage
        if (e.approval) done.reject(Error('unexpected approval'))
        if (e.status === 'done') done.resolve()
        if (e.status === 'blocked') done.reject(Error('Provider blocked or failed'))
      },
      (cmd, args, opts) =>
        spawn(
          cmd,
          args.concat(
            cmd === 'codex'
              ? ['--disable', 'hooks', '--disable', 'apps']
              : [
                  '--setting-sources',
                  'project',
                  '--strict-mcp-config',
                  '--tools',
                  '',
                  '--disable-slash-commands',
                ],
          ),
          { ...opts, env },
        ),
    )
    const timer = setTimeout(() => done.reject(Error('time limit exceeded')), 65000)
    try {
      worker.start('paid', provider, cwd, text, resume, {
        plan: true,
        effort: 'low',
        trackUsage: true,
        usageTotal: desktop.sessions[resume]?.usageTotal,
      })
      await done.promise
      if (!usage || usage.input_tokens + usage.output_tokens <= 0) throw Error('Missing usage')
      if (!session || (resume && session !== resume) || !answer?.includes(marker) || !stream)
        throw Error('Missing marker, stream or matching session')
      desktop.remember({ sessionId: session, cwd, provider }, completed)
      expected.input += usage.input_tokens
      expected.output += usage.output_tokens
      if (usage.cost == null) expected.missing++
      else expected.cost += usage.cost
      const restored = profile(dir, true, {})
      assert.deepEqual(restored.accountUsage(), [
        { provider, account: owner.slice(0, 8), ...expected },
      ])
      assert.equal(restored.transcript(session).length, resume ? 4 : 2)
      if (provider === 'codex') {
        assert.ok(completed.stats.usageTotal)
        assert.deepEqual(restored.sessions[session].usageTotal, {
          input: expected.input,
          output: expected.output,
        })
      }
      console.log(
        provider,
        resume ? 'cold resume' : 'initial',
        'correct marker, same identity validated, streamed:',
        stream,
        'account totals restored, reported cost:',
        usage.cost != null,
      )
      return session
    } finally {
      clearTimeout(timer)
      worker.prune(new Set())
    }
  }
  try {
    const id = await turn(
      'Session continuity check only. Do not use any tools or inspect any files. Reply with only this marker: ' +
        marker,
    )
    await turn(
      'Do not use tools or inspect files. Reply only with the exact marker I gave in my previous message.',
      id,
    )
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
    if (fs.readdirSync(cwd).length === 0) fs.rmdirSync(cwd)
  }
}
;(async () => {
  if (mode === '--check-login') {
    const { codex, claudeTokens } = require('../plan-limits.cjs')
    const { claudeOwner } = require('../usage.cjs')
    const [limits, owner, tokens] = await Promise.all([
      codex({ ...env, CODEX_HOME: process.env.CODEX_HOME }).catch(() => null),
      claudeOwner(),
      claudeTokens(process.env).catch(() => null),
    ])
    // Keep identifiers, quota values and local paths out of logs.
    const codexReady = !!limits?.windows?.length
    const totals = Number.isSafeInteger(limits?.today) || Number.isSafeInteger(limits?.lifetime)
    console.log('Codex rate limits available', codexReady, 'usage totals available', totals)
    console.log('Claude signed in', !!owner, 'local usage history available', !!tokens)
    if (!codexReady || !owner || !totals || !tokens) process.exitCode = 1
    return
  }
  for (const p of ['codex', 'claude'])
    try {
      await check(p)
    } catch (e) {
      console.error(p, e.message)
      process.exitCode = 1
    }
})()
