// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const { spawn } = require('node:child_process')
const { chat } = require('../chat.cjs')
const id = '11111111-1111-4111-8111-111111111111'
// Each agent completes its turn without any text. Warnings are not a failure.
const agents = {
  codex: `m.method === 'thread/start' ? { thread: { id: '${id}' }, model: 'x' } : m.method === 'turn/start' ? { turn: { id: 'u' } } : {}`,
  gemini: `m.method === 'initialize' ? { protocolVersion: 1, agentCapabilities: {} } : m.method === 'session/new' ? { sessionId: '${id}' } : { stopReason: 'end_turn' }`,
  claude: `{}`,
}
const script = (provider, exits) => `
console.error('a warning')
const send = (x) => console.log(JSON.stringify(x))
require('readline').createInterface({ input: process.stdin }).on('line', (line) => {
  const m = JSON.parse(line)
  if (${exits} && (m.type === 'user' || ['turn/start', 'session/prompt'].includes(m.method))) process.exit(1)
  if (m.type === 'control_request') send({ type: 'control_response', response: { request_id: m.request_id, subtype: 'success' } })
  else if (m.type === 'user') {
    send({ type: 'system', subtype: 'init', session_id: '${id}' })
    send({ type: 'result', result: '', session_id: '${id}' })
  } else if (m.id != null) {
    send({ jsonrpc: '2.0', id: m.id, result: ${agents[provider]} })
    if (m.method === 'turn/start') send({ method: 'turn/completed', params: { threadId: '${id}', turn: { id: 'u', status: 'completed' } } })
  }
})`
for (const provider of Object.keys(agents))
  for (const exits of [false, true])
    test(provider + (exits ? ' reports a lost connection' : ' completes a turn without text'), async (t) => {
      const events = []
      const { promise, resolve } = Promise.withResolvers()
      const worker = chat(
        (e) => {
          events.push(e)
          if (['done', 'blocked'].includes(e.status)) resolve(e)
        },
        () => spawn(process.execPath, ['-e', script(provider, exits)], { stdio: 'pipe' }),
      )
      t.after(() => worker.prune(new Set()))
      worker.start('tab', provider, process.cwd(), 'work')
      const end = await promise
      const turn = events.find((e) => e.turn)?.turn
      if (exits) {
        assert.equal(end.status, 'blocked')
        assert.ok(end.error)
        assert.equal(turn, undefined)
      } else {
        assert.equal(end.status, 'done')
        assert.equal(end.error, null)
        assert.equal(turn.answer, 'Finished without a written reply.')
      }
    })
