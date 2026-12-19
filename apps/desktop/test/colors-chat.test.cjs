// SPDX-License-Identifier: GPL-3.0-or-later
require('./fixture-path.cjs')
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { Terminal } = require('@xterm/xterm')
const { restore, lineText } = require('../scrollback.cjs')
const { chat, argumentsFor } = require('../chat.cjs')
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
  assert.deepEqual(args, ['app-server'])
  assert.throws(() => argumentsFor('codex', null, { model: '--bad' }))
  assert.throws(() => argumentsFor('claude', '-option'))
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
test('Claude CLI transport, session, usage and completed turn', async (t) => {
  const account = Promise.withResolvers()
  t.mock.method(require('../usage.cjs'), 'claudeOwner', () => account.promise)
  const provider = 'claude'
  const events = []
  const input = '한글 테스트'
  const start = (name, args) => {
    assert.equal(name, provider)
    assert.ok(!args.includes(input))
    assert.equal(args[args.indexOf('--permission-prompt-tool') + 1], 'stdio')
    assert.equal(args[args.indexOf('--input-format') + 1], 'stream-json')
    const child = require('./chat-fixture.cjs')(name, args)
    child.once('close', () => setImmediate(() => account.resolve('fixture-owner')))
    return child
  }
  const end = Promise.withResolvers()
  const worker = chat((e) => {
    events.push(e)
    if (e.status === 'done' || e.status === 'blocked') end.resolve(e)
  }, start)
  worker.start('tab', provider, process.cwd(), input, undefined, { trackUsage: true })
  const result = await end.promise
  assert.equal(result.status, 'done')
  assert.deepEqual(events.find((e) => e.turn).turn, { prompt: input, answer: '한글 응답' })
  assert.ok(events.some((e) => e.sessionId === 'aaaa0000-aaaa-4444-8888-dddddddddddd'))
  assert.equal(events.find((e) => e.turn).stats.owner, 'fixture-owner')
  assert.ok(events.some((e) => e.usage?.input_tokens === 3))
  assert.ok(events.some((e) => e.delta || e.activity))
})
