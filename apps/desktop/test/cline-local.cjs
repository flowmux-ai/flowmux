// SPDX-License-Identifier: GPL-3.0-or-later
// Opt-in Linux exercise of the installed Cline 3 ACP transport. Keep all
// provider configuration under a new HOME and serve both replies locally.
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { execFile, spawn } = require('node:child_process')
const { promisify } = require('node:util')
const { setTimeout: delay } = require('node:timers/promises')
const { chat } = require('../chat.cjs')
const { chatCatalog } = require('../chat-catalog.cjs')

async function run() {
  assert.equal(process.platform, 'linux')
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-cline-acp-'))
  const requests = []
  const server = require('node:http').createServer((req, res) => {
    let raw = ''
    req.on('data', (chunk) => (raw += chunk))
    req.on('end', () => {
      if (req.url !== '/v1/chat/completions') return res.writeHead(404).end()
      requests.push(JSON.parse(raw).messages)
      const chunk = {
        id: 'chatcmpl-local',
        object: 'chat.completion.chunk',
        created: Math.floor(Date.now() / 1000),
        model: 'gpt-4o',
      }
      res.writeHead(200, { 'Content-Type': 'text/event-stream' })
      const send = (delta, finish_reason = null) =>
        res.write(
          'data: ' +
            JSON.stringify({ ...chunk, choices: [{ index: 0, delta, finish_reason }] }) +
            '\n\n',
        )
      send({ role: 'assistant' })
      send({ content: 'Flowmux Cline 응답 ' + requests.length })
      send({}, 'stop')
      res.end('data: [DONE]\n\n')
    })
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  const url = 'http://127.0.0.1:' + server.address().port + '/v1'
  const env = {
    PATH: process.env.PATH,
    HOME: cwd,
    CLINE_DIR: path.join(cwd, '.cline'),
    CLINE_PROVIDER: 'openai-compatible',
    CLINE_MODEL: 'gpt-4o',
    CLINE_API_KEY: 'offline',
    OPENAI_BASE_URL: url,
    CLINE_BASE_URL: url,
    OPENAI_API_BASE: url,
    DBUS_SESSION_BUS_ADDRESS: 'disabled:',
    DO_NOT_TRACK: '1',
    NO_PROXY: '127.0.0.1',
    HTTPS_PROXY: 'http://127.0.0.1:1',
    HTTP_PROXY: 'http://127.0.0.1:1',
  }
  let events = []
  const children = []
  const launch = (file, args, opts) => {
    const child = spawn(file, args, { ...opts, cwd, env })
    children.push(child)
    return child
  }
  const worker = chat((e) => events.push(e), launch)
  try {
    await promisify(execFile)(
      'cline',
      [
        'auth',
        '--provider',
        'openai',
        '--apikey',
        'offline',
        '--modelid',
        'gpt-4o',
        '--baseurl',
        url,
      ],
      { cwd, env, timeout: 15000 },
    )
    const { clineAcp } = await chatCatalog('cline', cwd, launch)
    assert.equal(clineAcp, true)
    let session
    for (const prompt of ['First local question', 'Second local question']) {
      events = []
      worker.start('local', 'cline', cwd, prompt, session, { clineAcp })
      for (let i = 0; i < 300 && !events.some((e) => e.status === 'done' || e.error); i++)
        await delay(100)
      const event = events.find((e) => e.turn)
      assert.ok(event?.sessionId, events.find((e) => e.error)?.error || 'Missing Cline session')
      assert.equal(event.turn.answer, 'Flowmux Cline 응답 ' + requests.length)
      if (session) assert.equal(event.sessionId, session)
      session = event.sessionId
      worker.prune(new Set())
      for (
        let i = 0;
        i < 100 && children.some((c) => c.exitCode == null && c.signalCode == null);
        i++
      )
        await delay(50)
      assert.ok(children.every((c) => c.exitCode != null || c.signalCode != null))
    }
    assert.equal(requests.length, 2)
    assert.match(JSON.stringify(requests[1]), /First local question/)
    assert.match(JSON.stringify(requests[1]), /Flowmux Cline 응답 1/)
    console.log('Installed Cline resumed the same conversation after ACP process restart')
  } finally {
    worker.prune(new Set())
    server.close()
    fs.rmSync(cwd, { recursive: true, force: true, maxRetries: 4 })
  }
}
run().catch((e) => {
  console.error(e)
  process.exitCode = 1
})
