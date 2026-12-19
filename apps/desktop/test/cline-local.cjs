// SPDX-License-Identifier: GPL-3.0-or-later
// Opt-in exercise of the installed Cline 3 or OpenCode ACP transport. Keep all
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
  const open = process.argv.includes('--opencode')
  const provider = open ? 'opencode' : 'cline'
  if (!open) assert.equal(process.platform, 'linux')
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-cline-acp-'))
  const requests = []
  const server = require('node:http').createServer((req, res) => {
    let raw = ''
    req.on('data', (chunk) => (raw += chunk))
    req.on('end', () => {
      if (req.url !== '/v1/chat/completions') return res.writeHead(404).end()
      const { model, messages } = JSON.parse(raw)
      if (model !== 'title') requests.push(messages)
      const chunk = {
        id: 'chatcmpl-local',
        object: 'chat.completion.chunk',
        created: Math.floor(Date.now() / 1000),
        model,
      }
      res.writeHead(200, { 'Content-Type': 'text/event-stream' })
      const send = (delta, finish_reason = null) =>
        res.write(
          'data: ' +
            JSON.stringify({ ...chunk, choices: [{ index: 0, delta, finish_reason }] }) +
            '\n\n',
        )
      send({ role: 'assistant' })
      send({ content: model === 'title' ? 'Local' : 'Flowmux 응답 ' + requests.length })
      send({}, 'stop')
      if (open) {
        const usage = { prompt_tokens: 111, completion_tokens: 22, total_tokens: 133 }
        res.write('data: ' + JSON.stringify({ ...chunk, choices: [], usage }) + '\n\n')
      }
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
    if (open) {
      Object.assign(env, {
        OPENCODE_DISABLE_MODELS_FETCH: '1',
        OPENCODE_DISABLE_AUTOUPDATE: '1',
        OPENCODE_DISABLE_DEFAULT_PLUGINS: '1',
        OPENCODE_DISABLE_LSP_DOWNLOAD: '1',
        OPENCODE_DISABLE_TELEMETRY: '1',
        XDG_CONFIG_HOME: path.join(cwd, 'config'),
        XDG_DATA_HOME: path.join(cwd, 'data'),
        XDG_CACHE_HOME: path.join(cwd, 'cache'),
      })
      const local = {
        name: 'Local',
        npm: '@ai-sdk/openai-compatible',
        options: { baseURL: url, apiKey: 'offline' },
        models: { 'gpt-4o': { name: 'Test' }, title: { name: 'Title' } },
      }
      fs.writeFileSync(
        path.join(cwd, 'opencode.json'),
        JSON.stringify({
          model: 'local/gpt-4o',
          small_model: 'local/title',
          enabled_providers: ['local'],
          share: 'disabled',
          autoupdate: false,
          provider: { local },
        }),
      )
    } else {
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
    }
    let session
    for (const prompt of ['First local question', 'Second local question']) {
      events = []
      worker.start(
        'local',
        provider,
        cwd,
        prompt,
        session,
        open ? { model: 'local/gpt-4o' } : { clineAcp: true },
      )
      for (let i = 0; i < 300 && !events.some((e) => e.status === 'done' || e.error); i++)
        await delay(100)
      const event = events.find((e) => e.turn)
      assert.ok(event?.sessionId, events.find((e) => e.error)?.error || 'Missing ACP session')
      assert.equal(event.turn.answer, 'Flowmux 응답 ' + requests.length)
      if (open) assert.deepEqual(event.stats.usage, { input_tokens: 111, output_tokens: 22 })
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
    assert.match(JSON.stringify(requests[1]), /Flowmux 응답 1/)
    console.log(provider + ' resumed the same conversation after ACP process restart')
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
