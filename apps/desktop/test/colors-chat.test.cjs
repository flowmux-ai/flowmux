// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { Terminal } = require('@xterm/xterm')
const { restore, lineText } = require('../scrollback.cjs')
const { chat, argumentsFor } = require('../chat.cjs')
const { spawn } = require('node:child_process')
test('Restored xterm retains ANSI, 256-color and truecolor attributes without replaying commands', async () => {
  const t = new Terminal({ cols: 30, rows: 4 })
  const write = (data) => new Promise((resolve) => t.write(data, resolve))
  await write('\x1b[32mG\x1b[38;5;201mQ\x1b[38;2;21;45;154m한글')
  const b = t.buffer.normal
  const text = lineText(b.getLine(0), 30, b.getNullCell())
  const value = restore({ version: 2, text: text + '\x1b]9;notify\x07\x1b[2J' })
  assert.ok(!value.includes('\x1b]') && !value.includes('\x1b[2J'))
  await write('\r\n' + value)
  const line = b.getLine(1)
  assert.equal(line.getCell(0).getFgColor(), 2)
  assert.equal(line.getCell(1).getFgColor(), 201)
  assert.equal(line.getCell(2).getFgColor(), 0x152d9a)
  assert.ok(line.translateToString(true).startsWith('GQ한글'))
  assert.equal(restore('plain'), 'plain')
  t.dispose()
})
test('Provider flags keep model, effort, session and images separate from stdin', () => {
  const args = argumentsFor('codex', 'id', {
    model: 'my-model',
    effort: 'high',
    files: ['a b.png'],
  })
  assert.ok(
    args.includes('resume') &&
      args.includes('id') &&
      args.includes('model_reasoning_effort="high"') &&
      args.includes('a b.png'),
  )
  assert.throws(() => argumentsFor('codex', null, { model: '--bad' }))
  assert.throws(() => argumentsFor('claude', '-option'))
  assert.ok(argumentsFor('codex', 'id', { plan: true }).includes('sandbox_mode="read-only"'))
  assert.ok(argumentsFor('claude', null, { plan: true }).includes('plan'))
  const parentId = 'aaaaaaaa-aaaa-4444-8888-dddddddddddd'
  const child = require('../fork.cjs').fork({ provider: 'claude', sessionId: parentId })
  const argv = argumentsFor('claude', child.sessionId, { forkFrom: child.parentId })
  assert.deepEqual(argv.slice(-5), [
    '--resume',
    parentId,
    '--fork-session',
    '--session-id',
    child.sessionId,
  ])
  assert.throws(() => argumentsFor('claude', parentId, { forkFrom: parentId }))
  assert.throws(() => require('../fork.cjs').fork(child))
})
for (const provider of ['codex', 'claude'])
  test(provider + ' CLI transport, session, usage and completed turn', async () => {
    const events = []
    const input = '한글 테스트'
    const lines =
      provider === 'codex'
        ? [
            { type: 'thread.started', thread_id: 'flow-test' },
            { type: 'item.started', item: { type: 'command_execution', command: 'git status' } },
            { type: 'item.completed', item: { type: 'agent_message', text: '안녕' } },
            { type: 'turn.completed', usage: { input_tokens: 3 } },
          ]
        : [
            { type: 'system', subtype: 'init', session_id: 'flow-test' },
            { type: 'stream_event', event: { delta: { type: 'text_delta', text: '안' } } },
            { type: 'result', session_id: 'flow-test', result: '안녕', usage: { input_tokens: 3 } },
          ]
    const start = (name, args) => {
      assert.equal(name, provider)
      assert.ok(!args.includes(input))
      return spawn(
        process.execPath,
        [
          '-e',
          "const text=require('fs').readFileSync(0,'utf8'); if(text!==" +
            JSON.stringify(input) +
            ')process.exit(1); for(const line of ' +
            JSON.stringify(lines) +
            ')console.log(JSON.stringify(line))',
        ],
        { windowsHide: true },
      )
    }
    const end = Promise.withResolvers()
    const worker = chat((e) => {
      events.push(e)
      if (e.status === 'done' || e.status === 'blocked') end.resolve(e)
    }, start)
    worker.start('tab', provider, process.cwd(), input)
    const result = await end.promise
    assert.equal(result.status, 'done')
    assert.deepEqual(events.find((e) => e.turn).turn, { prompt: input, answer: '안녕' })
    assert.ok(events.some((e) => e.sessionId === 'flow-test'))
    assert.ok(events.some((e) => e.usage?.input_tokens === 3))
    assert.ok(events.some((e) => e.delta || e.activity))
  })
