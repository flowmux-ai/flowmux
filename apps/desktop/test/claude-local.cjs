// SPDX-License-Identifier: GPL-3.0-or-later
// Run the installed Claude binary with an isolated home, no interactive
// account, and a loopback Messages fixture. Never load user hooks.
const fs = require('node:fs')
const path = require('node:path')
const { spawn } = require('node:child_process')
const assert = require('node:assert/strict')
const { chat } = require('../chat.cjs')
async function run() {
  const dir = fs.mkdtempSync(
    path.join(process.env.FLOWMUX_TEST_TMP || require('node:os').tmpdir(), 'flowmux-claude-'),
  )
  const requests = []
  const server = require('node:http').createServer((req, res) => {
    if (!req.url.split('?')[0].endsWith('/messages')) return res.writeHead(404).end()
    let data = ''
    req.on('data', (chunk) => (data += chunk))
    req.on('end', () => {
      const body = JSON.parse(data)
      requests.push(body)
      res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' })
      const event = (type, fields) =>
        res.write('event: ' + type + '\ndata: ' + JSON.stringify({ type, ...fields }) + '\n\n')
      const usage = { input_tokens: 17, output_tokens: 4 }
      event('message_start', {
        message: {
          type: 'message',
          role: 'assistant',
          id: 'msg_' + requests.length,
          content: [],
          model: body.model,
          stop_reason: null,
          usage,
        },
      })
      const ask = requests.length === 1,
        write = requests.length === 2
      if (ask || write) {
        const questions = [
          {
            question: 'Which language?',
            header: 'Language',
            options: [
              { label: 'Korean', description: 'Korean documentation' },
              { label: 'English', description: 'English documentation' },
            ],
            multiSelect: false,
          },
        ]
        event('content_block_start', {
          index: 0,
          content_block: {
            type: 'tool_use',
            id: ask ? 'toolu_question' : 'toolu_write',
            name: ask ? 'AskUserQuestion' : 'Write',
            input: {},
          },
        })
        event('content_block_delta', {
          index: 0,
          delta: {
            type: 'input_json_delta',
            partial_json: JSON.stringify(
              ask ? { questions } : { file_path: path.join(dir, 'declined.md'), content: 'Test' },
            ),
          },
        })
      } else {
        event('content_block_start', { index: 0, content_block: { type: 'text', text: '' } })
        event('content_block_delta', {
          index: 0,
          delta: { type: 'text_delta', text: 'Claude 로컬 응답' },
        })
      }
      event('content_block_stop', { index: 0 })
      event('message_delta', {
        delta: { stop_reason: ask || write ? 'tool_use' : 'end_turn', stop_sequence: null },
        usage,
      })
      event('message_stop', {})
      res.end()
    })
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  const env = {
    HOME: dir,
    USERPROFILE: dir,
    CLAUDE_CONFIG_DIR: path.join(dir, 'claude'),
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1',
    DISABLE_AUTOUPDATER: '1',
    ANTHROPIC_API_KEY: 'fixture-only',
    ANTHROPIC_BASE_URL: 'http://127.0.0.1:' + server.address().port,
    NO_PROXY: 'localhost,127.0.0.1',
    HTTP_PROXY: 'http://127.0.0.1:1',
    HTTPS_PROXY: 'http://127.0.0.1:1',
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
  const launch = (cmd, args, opts) =>
    spawn(
      cmd,
      ['--setting-sources', '', '--strict-mcp-config', '--tools', 'AskUserQuestion,Write', ...args],
      { ...opts, env, timeout: 35000 },
    )
  const added = '이 작업에 한국어 예시도 포함해 주세요'
  async function submit(prompt, resume, settings) {
    const events = [],
      done = Promise.withResolvers()
    const worker = chat((event) => {
      events.push(event)
      if (event.approval && event.approval.questions) {
        const key = events.find((e) => e.steerKey)?.steerKey
        worker
          .steer('test', key, { prompt: added })
          .then((result) => {
            assert.equal(result.status, 'accepted')
            worker.answer('test', event.approval.key, 'Answer', ['한국어 문서'])
          })
          .catch(done.reject)
      } else if (event.approval) worker.answer('test', event.approval.key, 'Deny')
      if (event.status === 'blocked') done.reject(Error(event.error))
      if (event.status === 'done') done.resolve()
    }, launch)
    worker.start('test', 'claude', dir, prompt, resume, settings)
    await done.promise
    return events
  }
  try {
    const events = await submit('로컬 호출 테스트')
    assert.ok(requests.some((body) => JSON.stringify(body.messages).includes('로컬 호출 테스트')))
    assert.ok(events.some((e) => e.approval?.questions?.[0]?.title === 'Which language?'))
    assert.ok(requests.some((body) => JSON.stringify(body.messages).includes('한국어 문서')))
    assert.ok(events.some((e) => e.approval?.title === 'Allow Write'))
    assert.equal(events.find((e) => e.turn).turn.steers[0].prompt, added)
    assert.ok(requests.some((body) => JSON.stringify(body.messages).includes(added)))
    assert.equal(JSON.stringify(requests.at(-1).messages).split(added).length, 2)
    console.log('Claude received the extra message once before finishing its original turn')
    assert.ok(!fs.existsSync(path.join(dir, 'declined.md')))
    assert.ok(events.some((e) => e.delta))
    assert.equal(events.find((e) => e.turn)?.turn.answer, 'Claude 로컬 응답')
    const {
      sessionId,
      turn: { checkpoint },
    } = events.find((e) => e.turn)
    assert.ok(checkpoint)
    const restored = await require('../restore-work.cjs').restoreWork(
      { provider: 'claude', cwd: dir, sessionId },
      [{ own: true, checkpoint }],
      env,
    )
    assert.ok(restored[0]?.work.some((row) => row.title === 'Tool · Write' && row.failed))
    assert.ok(!JSON.stringify(restored).includes('한국어 문서'))
    assert.ok(!events.some((e) => e.work?.id === 'toolu_question'))
    console.log('Restored installed Claude write denial without the question response')
    const commands = events.find((e) => e.commands)?.commands
    assert.ok(commands?.length, 'Expected a Claude command catalog')
    assert.ok(!commands.some((c) => ['side', 'btw', 'clear'].includes(c.name)))
    console.log('Claude supplied ' + commands.length + ' distinct provider commands and skills')
    await submit('나중 질문', sessionId)
    const side = require('../fork.cjs').fork({ provider: 'claude', sessionId, cwd: dir }, launch)
    const reply = await submit('독립 질문', side.sessionId, { forkFrom: sessionId })
    assert.equal(reply.find((e) => e.turn)?.sessionId, side.sessionId)
    const sideHistory = JSON.stringify(requests.at(-1).messages)
    assert.ok(sideHistory.includes('나중 질문'))
    assert.equal(sideHistory.split('독립 질문').length, 2)
    console.log('Claude side question inherited the latest message on an independent session')
    const next = require('../fork.cjs').fork(
      { provider: 'claude', sessionId, cwd: dir },
      launch,
      checkpoint,
    )
    const forked = await submit('분기 프롬프트', next.sessionId, {
      forkFrom: sessionId,
      forkAt: checkpoint,
    })
    assert.equal(forked.find((e) => e.turn).sessionId, next.sessionId)
    const branch = JSON.stringify(requests.at(-1).messages)
    assert.ok(branch.includes('분기 프롬프트'))
    assert.ok(branch.includes('로컬 호출 테스트'))
    assert.ok(!branch.includes('나중 질문'))
    console.log('Claude CLI question, write denial, stream, resume and checkpoint fork passed')
    const image = await require('./local-image.cjs').imageInput(dir, 'claude')
    const imageOnly = await submit('', sessionId, { ...image })
    const content = requests.at(-1).messages.flatMap((m) => m.content)
    assert.ok(
      content.some(
        (m) =>
          m.type === 'image' &&
          m.source?.media_type === 'image/png' &&
          m.source.data === image.images[0],
      ),
    )
    assert.deepEqual(imageOnly.find((e) => e.turn).turn.imageIds, image.imageIds)
    console.log('Installed Claude supplied an image-only turn to the local model')
    if (process.env.FLOWMUX_TEST_TERMINAL_CLAUDE) await require('./terminal-claude.cjs')(dir, env)
  } finally {
    server.close()
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 250 })
  }
}
run().catch((e) => {
  console.error(e)
  process.exitCode = 1
})
