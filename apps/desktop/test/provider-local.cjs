// SPDX-License-Identifier: GPL-3.0-or-later
// Opt-in integration with the installed binary. All responses come from a
// loopback-only HTTP server. No account, user thread or provider API required.
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { spawn, execFileSync } = require('node:child_process')
const { chat } = require('../chat.cjs')
const { fork } = require('../fork.cjs')
async function run() {
  const cwd = fs.mkdtempSync(
    path.join(process.env.FLOWMUX_TEST_TMP || require('node:os').tmpdir(), 'flowmux-provider-'),
  )
  const home = path.join(cwd, 'codex')
  fs.mkdirSync(home)
  execFileSync('git', ['init', '-q'], { cwd, windowsHide: true })
  const requests = []
  const server = require('node:http').createServer((req, res) => {
    if (!req.url.endsWith('/responses') || req.method !== 'POST') return res.writeHead(404).end()
    let data = ''
    req.on('data', (chunk) => (data += chunk))
    req.on('end', () => {
      requests.push(JSON.parse(data))
      res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' })
      const send = (type, obj) =>
        res.write('event: ' + type + '\ndata: ' + JSON.stringify({ type, ...obj }) + '\n\n')
      const id = 'resp_' + requests.length
      send('response.created', { response: { id, status: 'in_progress' } })
      const item = {
        type: 'message',
        id: 'msg_' + requests.length,
        role: 'assistant',
        status: 'completed',
        content: [{ type: 'output_text', text: '로컬 응답 ' + requests.length, annotations: [] }],
      }
      send('response.output_item.added', {
        output_index: 0,
        item: { ...item, status: 'in_progress', content: [] },
      })
      send('response.output_text.delta', {
        item_id: item.id,
        output_index: 0,
        content_index: 0,
        delta: item.content[0].text,
      })
      send('response.output_item.done', { output_index: 0, item })
      send('response.completed', {
        response: {
          id,
          model: 'gpt-5',
          status: 'completed',
          output: [item],
          usage: { input_tokens: 35, output_tokens: 5, total_tokens: 40 },
        },
      })
      res.end()
    })
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  const url = 'http://127.0.0.1:' + server.address().port + '/v1'
  const env = {
    CODEX_HOME: home,
    HOME: cwd,
    USERPROFILE: cwd,
    OPENAI_BASE_URL: url,
    NO_PROXY: '127.0.0.1,localhost',
    HTTPS_PROXY: 'http://127.0.0.1:1',
    HTTP_PROXY: 'http://127.0.0.1:1',
    NO_COLOR: '1',
  }
  for (const key of [
    'SystemRoot',
    'WINDIR',
    'ComSpec',
    'Path',
    'PATH',
    'PATHEXT',
    'TEMP',
    'TMP',
    'LANG',
  ])
    if (process.env[key]) env[key] = process.env[key]
  fs.writeFileSync(
    path.join(home, 'config.toml'),
    `model="gpt-5"
model_provider="local_test"
check_for_update_on_startup=false
sandbox_mode="read-only"
[analytics]
enabled=false
[model_providers.local_test]
name="Flowmux test"
base_url="${url}"
wire_api="responses"
requires_openai_auth=false
`,
  )
  function launch(cmd, args, opts) {
    return spawn(cmd, args, { ...opts, env, timeout: 30000 })
  }
  const checkpoints = []
  async function turn(prompt, resume) {
    const events = []
    const done = Promise.withResolvers()
    chat((event) => {
      events.push(event)
      if (event.status === 'blocked') done.reject(Error(event.error))
      if (event.status === 'done') done.resolve()
    }, launch).start('tab', 'codex', cwd, prompt, resume, { plan: true })
    await done.promise
    assert.ok(
      events.some((e) => e.delta),
      'Expected streaming output',
    )
    assert.equal(events.find((e) => e.turn)?.turn.answer, '로컬 응답 ' + requests.length)
    checkpoints.push(events.find((e) => e.turn).turn.checkpoint)
    return events.find((e) => e.turn).sessionId
  }
  try {
    const sessionId = await turn('원래 대화')
    assert.equal(requests.length, 1)
    assert.ok(JSON.stringify(requests[0].input).includes('Plan only.'))
    const child = await fork({ cwd, provider: 'codex', sessionId }, launch)
    assert.notEqual(child.sessionId, sessionId)
    assert.equal(requests.length, 1)
    assert.equal(await turn('분기 대화', child.sessionId), child.sessionId)
    assert.equal(await turn('원본 재개', sessionId), sessionId)
    assert.ok(JSON.stringify(requests[1].input).includes('원래 대화'))
    assert.ok(!JSON.stringify(requests[2].input).includes('분기 대화'))
    assert.ok(checkpoints[0])
    const earlier = await fork({ cwd, provider: 'codex', sessionId }, launch, checkpoints[0])
    assert.equal(requests.length, 3)
    assert.equal(await turn('중간 분기', earlier.sessionId), earlier.sessionId)
    const history = JSON.stringify(requests[3].input)
    assert.ok(history.includes('원래 대화'))
    assert.ok(!history.includes('원본 재개'), 'Older fork included later prompt')
    assert.ok(!history.includes('분기 대화'))
    console.log(
      'Local Codex CLI: plan, full and checkpoint forks, isolated child and parent resume passed',
    )
  } finally {
    server.close()
    fs.rmSync(cwd, { recursive: true, force: true, maxRetries: 5, retryDelay: 250 })
  }
}
run().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
