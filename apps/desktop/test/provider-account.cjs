// SPDX-License-Identifier: GPL-3.0-or-later
// This test makes two real requests per provider. Never run it in CI.
const { chat } = require('../chat.cjs')
if (process.env.CI || process.argv[2] !== '--use-paid-accounts') {
  console.error('Requires --use-paid-accounts outside CI. Uses Codex and Claude account quota.')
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
  let usageTotal, owner
  async function turn(text, resume) {
    let session,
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
          usageTotal = e.stats.usageTotal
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
        usageTotal,
      })
      await done.promise
      if (!usage || usage.input_tokens + usage.output_tokens <= 0) throw Error('Missing usage')
      if (!session || (resume && session !== resume) || !answer?.includes(marker) || !stream)
        throw Error('Missing marker, stream or matching session')
      console.log(
        provider,
        resume ? 'cold resume' : 'initial',
        'correct marker, same identity validated, streamed:',
        stream,
        'usage reported:',
        !!usage,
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
    if (fs.readdirSync(cwd).length === 0) fs.rmdirSync(cwd)
  }
}
;(async () => {
  for (const p of ['codex', 'claude'])
    try {
      await check(p)
    } catch (e) {
      console.error(p, e.message)
      process.exitCode = 1
    }
})()
