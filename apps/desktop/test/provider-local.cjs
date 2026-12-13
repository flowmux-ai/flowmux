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
  const skill = path.join(home, 'skills', 'local-notes')
  fs.mkdirSync(skill, { recursive: true })
  fs.writeFileSync(
    path.join(skill, 'SKILL.md'),
    '---\nname: local-notes\ndescription: Check the local test notes.\n---\nOffline verification marker FM-5182',
  )
  execFileSync('git', ['init', '-q'], { cwd, windowsHide: true })
  const requests = []
  let checkWork = false
  const suspended = Promise.withResolvers()
  const waiting = Promise.withResolvers(),
    release = Promise.withResolvers()
  const server = require('node:http').createServer((req, res) => {
    if (!req.url.endsWith('/responses') || req.method !== 'POST') return res.writeHead(404).end()
    let data = ''
    req.on('data', (chunk) => (data += chunk))
    req.on('end', async () => {
      requests.push(JSON.parse(data))
      res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' })
      const send = (type, obj) =>
        res.write('event: ' + type + '\ndata: ' + JSON.stringify({ type, ...obj }) + '\n\n')
      const id = 'resp_' + requests.length
      send('response.created', { response: { id, status: 'in_progress' } })
      if (checkWork) {
        checkWork = false
        const item = {
          type: 'function_call',
          call_id: 'call_history',
          id: 'fc_history',
          name: 'exec_command',
          arguments: JSON.stringify({ cmd: 'echo FlowmuxLocal' }),
        }
        send('response.output_item.added', { output_index: 0, item: { ...item, arguments: '' } })
        send('response.output_item.done', { output_index: 0, item })
        send('response.completed', {
          response: { id, model: 'gpt-5', status: 'completed', output: [item] },
        })
        return res.end()
      }
      if (requests.length === 5) {
        suspended.resolve()
        return
      }
      if (requests.length === 8) {
        waiting.resolve()
        await release.promise
      }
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
  const closed = [],
    children = [],
    samples = []
  const measuring = process.argv.includes('--memory')
  function measure(stage, child = children[0]) {
    if (!measuring) return
    assert.equal(child.exitCode, null)
    const data = execFileSync(
      'powershell.exe',
      [
        '-NoProfile',
        '-NonInteractive',
        '-File',
        path.join(__dirname, 'provider-memory.ps1'),
        '-RootId',
        String(child.pid),
        '-Stage',
        stage,
      ],
      { windowsHide: true, encoding: 'utf8', timeout: 15000 },
    )
    samples.push(...JSON.parse(data))
  }
  function launch(cmd, args, opts) {
    const child = spawn(cmd, args, { ...opts, env, timeout: measuring ? 90000 : 30000 })
    children.push(child)
    closed.push(new Promise((resolve) => child.once('close', resolve)))
    return child
  }
  const checkpoints = []
  let events, done
  const worker = chat((event) => {
    events.push(event)
    if (event.approval) worker.answer('tab', event.approval.key, 'Deny')
    if (event.status === 'blocked') done.reject(Error(event.error))
    if (event.status === 'done' || event.status === 'idle') done.resolve(event.status)
  }, launch)
  async function turn(prompt, resume, tab = 'tab') {
    events = []
    done = Promise.withResolvers()
    worker.start(tab, 'codex', cwd, prompt, resume, { plan: true })
    assert.equal(await done.promise, 'done')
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
    assert.ok(events.find((e) => e.commands)?.commands.some((c) => c.name === 'local-notes'))
    measure('first')
    assert.equal(requests.length, 1)
    assert.ok(JSON.stringify(requests[0].input).includes('Plan only.'))
    const child = await fork({ cwd, provider: 'codex', sessionId }, launch)
    assert.notEqual(child.sessionId, sessionId)
    assert.equal(requests.length, 1)
    assert.equal(await turn('분기 대화', child.sessionId, 'fork'), child.sessionId)
    const launches = closed.length
    assert.equal(await turn('원본 재개', sessionId), sessionId)
    assert.equal(closed.length, launches)
    measure('follow_up')
    assert.ok(JSON.stringify(requests[1].input).includes('원래 대화'))
    assert.ok(!JSON.stringify(requests[2].input).includes('분기 대화'))
    assert.ok(checkpoints[0])
    const earlier = await fork({ cwd, provider: 'codex', sessionId }, launch, checkpoints[0])
    assert.equal(requests.length, 3)
    assert.equal(await turn('중간 분기', earlier.sessionId, 'fork'), earlier.sessionId)
    const history = JSON.stringify(requests[3].input)
    assert.ok(history.includes('원래 대화'))
    assert.ok(!history.includes('원본 재개'), 'Older fork included later prompt')
    assert.ok(!history.includes('분기 대화'))
    events = []
    done = Promise.withResolvers()
    const beforeStop = closed.length
    worker.start('tab', 'codex', cwd, '중단 시험', sessionId, { plan: true })
    await Promise.race([done.promise, suspended.promise])
    worker.stop('tab')
    assert.equal(await done.promise, 'idle')
    assert.ok(!events.some((e) => e.turn))
    assert.equal(await turn('중단 후 계속', sessionId), sessionId)
    assert.equal(requests.length, 6)
    assert.equal(closed.length, beforeStop)
    measure('after_interrupt')
    worker.detach('tab')
    await closed[0]
    assert.equal(await turn('재연결', sessionId), sessionId)
    assert.equal(closed.length, beforeStop + 1)
    measure('cold_resume', children.at(-1))
    events = []
    done = Promise.withResolvers()
    const before = closed.length
    worker.start('tab', 'codex', cwd, '진행 중 지시 시험', sessionId, { plan: true })
    await Promise.race([done.promise, waiting.promise])
    const added = '진행 중 지시를 반영해 주세요'
    const reply = await worker.steer('tab', events.find((e) => e.steerKey)?.steerKey, {
      prompt: added,
      plan: true,
    })
    assert.equal(reply.status, 'accepted', reply.error)
    release.resolve()
    assert.equal(await done.promise, 'done')
    assert.equal(closed.length, before)
    assert.equal(events.filter((e) => e.turn).length, 1)
    assert.equal(events.find((e) => e.turn).turn.steers[0].prompt, added)
    assert.equal(requests.length, 9)
    assert.equal(JSON.stringify(requests[8].input).split(added).length, 2)
    console.log('Codex received the extra message once during the active turn')
    if (!measuring) {
      assert.equal(await turn('/local-notes test', sessionId), sessionId)
      assert.ok(JSON.stringify(requests.at(-1).input).includes('FM-5182'))
      console.log('Installed Codex resolved a temporary skill in Plan mode')
      async function command(prompt, expected) {
        events = []
        done = Promise.withResolvers()
        worker.start('tab', 'codex', cwd, prompt, sessionId, { plan: true })
        assert.equal(await done.promise, 'done')
        const saved = events.find((e) => e.turn)
        assert.equal(saved.sessionId, sessionId)
        assert.match(saved.turn.answer, expected)
        console.log('CLI command passed', prompt)
      }
      await command('/goal', /no goal/)
      await command('/review check tests', /로컬 응답|findings|issues/i)
      await command('/compact', /Conversation compacted/)
      const image = await require('./local-image.cjs').imageInput(cwd, 'codex')
      events = []
      done = Promise.withResolvers()
      worker.start('tab', 'codex', cwd, '', sessionId, { plan: true, ...image })
      assert.equal(await done.promise, 'done')
      assert.ok(JSON.stringify(requests.at(-1).input).includes('data:image/png;base64,'))
      assert.deepEqual(events.find((e) => e.turn).turn.imageIds, image.imageIds)
      console.log('Installed Codex supplied PNG input to the local model')
      if (process.argv.includes('--work')) {
        checkWork = true
        await turn('Check command history', sessionId)
        const checkpoint = checkpoints.at(-1)
        const restored = await require('../restore-work.cjs').restoreWork(
          { provider: 'codex', cwd, sessionId },
          [{ own: true, checkpoint }],
          env,
        )
        const row = restored[0]?.work.find((work) => work.id === 'call_history')
        assert.match(row?.title, /FlowmuxLocal/)
        if (events.some((e) => e.approval)) assert.ok(row.failed)
        console.log('Restored installed Codex command using saved turn and thread IDs')
      }
    }
    if (measuring) console.log(JSON.stringify(samples))
    console.log(
      'Local Codex CLI passed streaming, fork isolation, checkpoint, interrupt, same process follow-up and cold resume',
    )
  } finally {
    release.resolve()
    worker.prune(new Set())
    server.closeAllConnections()
    server.close()
    await Promise.all(closed)
    fs.rmSync(cwd, { recursive: true, force: true, maxRetries: 5, retryDelay: 250 })
  }
}
run().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
