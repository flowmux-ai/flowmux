// SPDX-License-Identifier: GPL-3.0-or-later
// A local cline-sr process fixture; never authenticates or contacts a provider.
const fs = require('node:fs')
const path = require('node:path')
const { spawn } = require('node:child_process')
if (require.main !== module) {
  module.exports = (_file, args, options = {}, launch = spawn) =>
    launch(process.execPath, [__filename, ...args], {
      ...options,
      env: { ...options.env, ELECTRON_RUN_AS_NODE: '1' },
    })
} else {
  const args = process.argv.slice(2)
  const mode = process.env.FLOWMUX_TEST_CLINE
  if (args.includes('--acp')) {
    if (args.length !== 1 || mode !== 'acp') process.exit(15)
    require('./acp-fixture.cjs')
  } else if (args.includes('--help')) {
    if (mode === 'timeout') {
      spawn(
        process.execPath,
        [
          '-e',
          'setInterval(() => require("node:fs").writeFileSync(process.argv[1], String(Date.now())), 30)',
          process.env.FLOWMUX_TEST_CLINE_TARGET,
        ],
        { stdio: 'ignore' },
      )
      setInterval(() => {}, 1000)
    } else {
      console.log(
        mode === 'bad-help'
          ? 'Cline: --jsonish'
          : mode === 'acp'
            ? 'Cline: --json --acp'
            : 'Cline: --json output; --id SESSION',
      )
      process.exit(mode === 'bad-exit' ? 2 : 0)
    }
  } else {
    const sessionId = '1796100943648_fixture'
    const prompt = args.at(-1)
    const dir = process.env.CLINE_TOOL_APPROVAL_DIR
    if (
      args[0] !== '--json' ||
      args[1] !== '--auto-approve' ||
      args[2] !== 'false' ||
      args.at(-2) !== '--' ||
      !dir ||
      process.env.CLINE_TOOL_APPROVAL_MODE !== 'desktop'
    )
      process.exit(10)
    if (prompt === 'Resume fixture' && !args.includes('--id')) process.exit(14)
    if (args.includes('--id') && args[args.indexOf('--id') + 1] !== sessionId) process.exit(11)
    if (process.platform !== 'win32' && (fs.statSync(dir).mode & 0o777) !== 0o700) process.exit(12)
    const send = (event) => console.log(JSON.stringify({ sessionId, ...event }))
    const agent = (event) => send({ type: 'agent_event', event })
    const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
    const request = async (requestId, toolName, input, partial = false) => {
      const file = path.join(dir, `${sessionId}.request.${requestId}.json`)
      const body = JSON.stringify({ requestId, toolName, input })
      fs.writeFileSync(file, partial ? '{' : body)
      if (partial) {
        await sleep(220)
        fs.writeFileSync(file, body)
      }
      const decision = file.replace('.request.', '.decision.')
      for (let i = 0; i < 200; i++) {
        if (fs.existsSync(decision)) {
          if (process.platform !== 'win32' && (fs.statSync(decision).mode & 0o777) !== 0o600)
            throw Error('Decision mode')
          return JSON.parse(fs.readFileSync(decision, 'utf8'))
        }
        await sleep(25)
      }
      throw Error('No tool decision')
    }
    ;(async () => {
      send({ type: 'hook_event', hookEventName: 'agent_start' })
      if (mode === 'crash') {
        console.error('\x1b[31mFixture CLI failure\x1b[0m')
        process.exit(2)
      }
      if (mode === 'symlink') {
        fs.symlinkSync(
          process.env.FLOWMUX_TEST_CLINE_TARGET,
          path.join(dir, `${sessionId}.request.attack.json`),
        )
        await sleep(5000)
        return
      }
      if (mode === 'stop') {
        spawn(
          process.execPath,
          [
            '-e',
            'setInterval(() => require("node:fs").writeFileSync(process.argv[1], String(Date.now())), 30)',
            process.env.FLOWMUX_TEST_CLINE_TARGET,
          ],
          { stdio: 'ignore' },
        )
        await request('stop', 'execute_command', {
          command: 'fixture child running',
        })
        await sleep(5000)
        return
      }
      if (mode === 'permissions') {
        const read = await request('read', 'read_file', { path: 'fixture.txt' }, true)
        if (!read.approved) throw Error('Read rejected')
        const allow = await request('allow', 'execute_command', {
          command: 'echo fixture',
        })
        const deny = await request('deny', 'write_to_file', {
          path: 'fixture.txt',
        })
        const answer = await request('question', 'ask_followup_question', {
          question: 'Which fixture?',
          options: [{ label: 'Local' }, { label: 'Offline' }],
        })
        if (
          !allow.approved ||
          deny.approved ||
          !answer.approved ||
          answer.reason !== 'Local answer'
        )
          throw Error('Wrong decisions')
      }
      if (mode === 'auto') {
        const allow = await request('auto', 'execute_command', {
          command: 'echo automatic',
        })
        if (!allow.approved) throw Error('Auto allow failed')
      }
      agent({
        type: 'content_start',
        contentType: 'tool',
        toolCallId: 'read-tool',
        toolName: 'read_file',
        input: { path: 'fixture.txt' },
      })
      agent({
        type: 'content_end',
        contentType: 'tool',
        toolCallId: 'read-tool',
      })
      if (mode !== 'final-only') {
        agent({
          type: 'content_start',
          contentType: 'text',
          text: 'Cline fixture ',
        })
        agent({ type: 'content_start', contentType: 'text', text: 'response' })
      }
      if (mode === 'aborted') send({ type: 'run_aborted' })
      else if (mode !== 'missing')
        send({
          type: 'run_result',
          finishReason: mode === 'failed' ? 'error' : 'completed',
          text: mode === 'failed' ? 'Fixture turn failed' : 'Cline fixture response',
          usage: { inputTokens: 12, outputTokens: 3, totalCost: 0.01 },
        })
      if (mode === 'flush') await sleep(250)
    })().catch((error) => {
      console.error(error.message)
      process.exitCode = 13
    })
  }
}
