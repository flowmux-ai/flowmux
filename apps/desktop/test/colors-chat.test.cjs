// SPDX-License-Identifier: GPL-3.0-or-later
require('./fixture-path.cjs')
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { Terminal } = require('@xterm/xterm')
const { restore, lineText, historyTail, historyBudget, rowsBeforePrompt } = require('../scrollback.cjs')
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
test('A long missing query translates each continuation once, including repeated prefixes', () => {
  const { outputScanner } = require('../scrollback.cjs')
  let reads = 0
  const row = { isWrapped: true, length: 80, getCell() {}, translateToString() { reads++; return 'a'.repeat(80) } }
  const buffer = { getLine: () => row }
  const matches = outputScanner('a'.repeat(4095) + 'b', true)
  for (let line = 4999; line >= 0; line--) assert.equal(matches(buffer, line), false)
  assert.equal(reads, 5000)
})
test('Output search crosses soft wraps only and selects all matching rows once', async () => {
  const { outputMatch } = require('../scrollback.cjs')
  const term = new Terminal({ cols: 6, rows: 8 })
  await new Promise((resolve) => term.write('한글Remote output\r\nRemote\r\noutput', resolve))
  const b = term.buffer.normal
  assert.deepEqual(outputMatch(b, 0, 'remote output', false), {
    text: '한글Remote output',
    end: 2,
  })
  assert.equal(outputMatch(b, 0, 'remote output', true), undefined)
  assert.equal(outputMatch(b, 0, 'output', false), undefined)
  assert.equal(outputMatch(b, 3, 'Remoteoutput', true), undefined)
  assert.equal(outputMatch(b, 3, 'Remote', true).end, 3)
  await new Promise((resolve) => term.write('\r\nABCDE한글', resolve))
  assert.deepEqual(outputMatch(b, 5, 'E한', true), { text: 'ABCDE한글', end: 6 })
  assert.equal(outputMatch(b, 5, 'E 한', true), undefined)
  for (const q of ['remote output', 'remote', 'out', 'remoteoutput', '한글r', 'ut', ' ', 'e한', 'e 한']) {
    const matches = require('../scrollback.cjs').outputScanner(q, false)
    for (let i = b.length - 1; i >= 0; i--)
      assert.equal(matches(b, i), !!outputMatch(b, i, q, false), q + ' on row ' + i)
  }
  term.dispose()
})

test('History keeps whole UTF-8 characters and SGR, including an oversized last row', () => {
  const row = '\x1b[0;38;2;30;40;50m한글🌊"\\'.repeat(24) + '\x1b[0mEND'
  for (let limit = 88; limit <= 160; limit++) {
    const tail = historyTail(2, (i) => (i ? '' : row), limit)
    assert.ok(tail.trimmed)
    assert.ok(tail.text.endsWith('END'))
    assert.ok(tail.text.isWellFormed())
    assert.ok(Buffer.byteLength(JSON.stringify(tail.text)) <= limit)
    const kept = tail.text.split('\r\n').at(-1)
    assert.doesNotMatch(kept.replace(/\x1b\[[\d;]+m/g, ''), /[0-9;m\x1b]/)
  }
})

test('An idle prompt is left out of the saved history, but input and output are kept', async () => {
  const kept = async (text, cols = 40) => {
    const t = new Terminal({ cols, rows: 6 })
    await new Promise((resolve) => t.write(text, resolve))
    const rows = rowsBeforePrompt(t.buffer.normal, (row) => row)
    const lines = Array.from({ length: rows }, (_, i) => t.buffer.normal.getLine(i).translateToString(true))
    t.dispose()
    return lines.join('\n').trimEnd()
  }
  for (const prompt of ['$ ', 'root@vm:~# ', '/tmp/a b 17:42:48 $ ', '~/src ❯ ', 'PS C:\\a> ', 'C:\\a>'])
    assert.equal(await kept(prompt + 'ls\r\nusr\r\n' + prompt), prompt + 'ls\nusr', prompt)
  for (const text of ['$ ls\r\nusr', '$ ls -', 'total 50%', '$ \r\nbelow\x1b[A\r\x1b[2C', '$ ls\x1b[2D'])
    assert.match(await kept(text), /usr|-|50%|below|ls/, text)
  assert.equal(await kept('abcdefgh$ ', 6), 'abcdef\ngh$')
})

test('120 saved histories stay within 8 MiB without dropping newer rows', () => {
  const allocate = historyBudget(120)
  const history = {}
  let size = 0
  for (let n = 0; n < 120; n++) {
    const row = '한글🌊"\\'.repeat(500)
    const tail = historyTail(3000, (i) => row + i, allocate(size))
    assert.ok(tail.text.startsWith('[Earlier terminal output was trimmed]'))
    assert.ok(tail.text.endsWith('2999'))
    size = tail.size
    history[require('node:crypto').randomUUID()] = { version: 2, text: tail.text }
  }
  const bytes = Buffer.byteLength(JSON.stringify(history))
  assert.ok(bytes > 7 * 1024 * 1024 && bytes <= 8 * 1024 * 1024)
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
test('A burst of text is delivered in order before the final answer with fewer view updates', async (t) => {
  const end = Promise.withResolvers()
  const events = []
  const worker = chat((event) => {
    events.push(event)
    if (event.status === 'done' || event.status === 'blocked') end.resolve(event)
  }, (name, args, options) => require('./chat-fixture.cjs')(name, args, {
    ...options, env: { ...options.env, FLOWMUX_BENCH_LAYOUT: 'scale' },
  }))
  t.after(() => worker.prune(new Set()))
  worker.start('tab', 'codex', process.cwd(), 'Later message')
  assert.equal((await end.promise).status, 'done')
  const streamed = events.filter(e => e.delta)
  assert.equal(streamed.map(e => e.delta).join(''), 'token '.repeat(512))
  assert.ok(streamed.length < 512)
  assert.ok(events.indexOf(streamed.at(-1)) < events.findIndex(e => e.text))
  assert.equal(events.find(e => e.turn).turn.answer, 'token '.repeat(512) + 'Later response')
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
  const { at, ...turn } = events.find((e) => e.turn).turn
  assert.ok(Math.abs(Date.now() - at) < 60000)
  assert.deepEqual(turn, { prompt: input, answer: '한글 응답' })
  assert.ok(events.some((e) => e.sessionId === 'aaaa0000-aaaa-4444-8888-dddddddddddd'))
  assert.equal(events.find((e) => e.turn).stats.owner, 'fixture-owner')
  assert.ok(events.some((e) => e.usage?.input_tokens === 3))
  assert.ok(events.some((e) => e.delta || e.activity))
})
