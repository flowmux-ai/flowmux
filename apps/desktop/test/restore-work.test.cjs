// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { restoreWork } = require('../restore-work.cjs')
const { mergeWork, updateWork, finishWork } = require('../transcript-work.cjs')

function fixture(t, provider) {
  const home = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-work-'))
  t.after(() => fs.rmSync(home, { recursive: true, force: true }))
  const cwd = path.join(home, 'work 한글')
  const sessionId = randomUUID(),
    checkpoint = randomUUID()
  const dir =
    provider === 'codex'
      ? path.join(home, '.codex', 'sessions', '2026', '12', '13')
      : path.join(home, '.claude', 'projects', cwd.replace(/[^a-zA-Z0-9]/g, '-'))
  fs.mkdirSync(dir, { recursive: true })
  const file = path.join(dir, sessionId + '.jsonl')
  return {
    cwd,
    sessionId,
    checkpoint,
    file,
    write: (records) =>
      fs.writeFileSync(
        file,
        records.map((r) => (typeof r === 'string' ? r : JSON.stringify(r))).join('\n') + '\n',
      ),
    read: (rows = [{ own: true, checkpoint }]) =>
      restoreWork({ provider, sessionId, cwd }, rows, { HOME: home }),
  }
}
test('Codex uses a bounded tail and checks metadata, thread, saved checkpoint and call ID', async (t) => {
  const { checkpoint, sessionId, cwd, write, read } = fixture(t, 'codex')
  const meta = { type: 'session_meta', payload: { cwd, id: sessionId } }
  const command = {
    type: 'event_msg',
    payload: {
      type: 'item_completed',
      thread_id: sessionId,
      turn_id: checkpoint,
      item: { type: 'CommandExecution', command: ['Get-Location'], id: 'run' },
    },
  }
  const output = {
    type: 'response_item',
    payload: {
      type: 'function_call_output',
      call_id: 'run',
      internal_chat_message_metadata_passthrough: { turn_id: checkpoint },
      output: 'Process exited with code 2\nOutput:\nmissing',
    },
  }
  write([
    meta,
    'z'.repeat(3 * 1024 * 1024),
    '{invalid',
    command,
    output,
    {
      ...command,
      payload: {
        ...command.payload,
        thread_id: randomUUID(),
        item: { ...command.payload.item, id: 'wrong' },
      },
    },
    {
      ...output,
      payload: {
        ...output.payload,
        output: 'wrong',
        internal_chat_message_metadata_passthrough: { turn_id: randomUUID() },
      },
    },
  ])
  const [{ work }] = await read()
  assert.equal(work.length, 1)
  assert.equal(work[0].failed, true)
  assert.equal(work[0].detail, 'Get-Location\nmissing\nExit code 2')
  assert.deepEqual(await read([{ own: true, steered: true, checkpoint }]), [])
  assert.deepEqual(await read([{ own: true, checkpoint: randomUUID() }]), [])
  const call = {
    type: 'response_item',
    payload: {
      type: 'function_call',
      name: 'exec_command',
      call_id: 'run',
      arguments: JSON.stringify({ cmd: 'echo hello' }),
      internal_chat_message_metadata_passthrough: { turn_id: checkpoint },
    },
  }
  write([meta, call, output])
  const [recovered] = await read()
  assert.equal(recovered.work[0].detail, 'echo hello\nmissing\nExit code 2')
  assert.equal(recovered.work[0].failed, true)
  write([meta, call, command, output])
  assert.deepEqual((await read())[0].work, work)
  write([meta, call, { ...output, payload: { ...output.payload, call_id: 'unrelated' } }])
  assert.deepEqual(await read(), [])
  write([
    meta,
    call,
    {
      ...output,
      payload: {
        ...output.payload,
        internal_chat_message_metadata_passthrough: { turn_id: randomUUID() },
      },
    },
  ])
  assert.deepEqual(await read(), [])
  for (const extra of [
    { cwd: path.dirname(cwd) },
    { id: randomUUID() },
    { source: { subagent: {} } },
  ]) {
    write([{ ...meta, payload: { ...meta.payload, ...extra } }, command, output])
    assert.deepEqual(await read(), [])
  }
})
test('Claude follows parent UUIDs and excludes sidechains, unanswered questions and unrelated results', async (t) => {
  const { checkpoint, sessionId, cwd, write, read } = fixture(t, 'claude')
  const row = (uuid, parentUuid, type, part) => ({
    uuid,
    parentUuid,
    cwd,
    sessionId,
    type,
    message: { content: [part] },
  })
  const use = randomUUID(),
    result = randomUUID(),
    q = randomUUID(),
    answer = randomUUID()
  const tool = { type: 'tool_use', id: 'child', name: 'Grep', input: { pattern: 'shell' } }
  const records = [
    row(q, null, 'assistant', { ...tool, name: 'AskUserQuestion', id: 'question' }),
    row(answer, q, 'user', { type: 'tool_result', tool_use_id: 'question', content: 'sensitive' }),
    row(use, answer, 'assistant', tool),
    row(result, use, 'user', { type: 'tool_result', tool_use_id: 'child', content: 'expected' }),
    row(randomUUID(), use, 'user', { type: 'tool_result', tool_use_id: 'child', content: 'wrong' }),
    row(checkpoint, result, 'assistant', { type: 'text', text: 'done' }),
  ]
  write(records)
  const [{ work }] = await read()
  assert.equal(work.length, 1)
  assert.equal(work[0].detail, 'shell\n\nexpected')
  for (const extra of [
    { sessionId: randomUUID() },
    { cwd: path.dirname(cwd) },
    { isSidechain: true },
    { parentUuid: checkpoint },
  ]) {
    write([...records.slice(0, -1), { ...records.at(-1), ...extra }])
    assert.deepEqual(await read(), [])
  }
})
test('Claude finds a transcript recorded under the resolved cwd of a linked folder', async (t) => {
  const home = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-work-'))
  t.after(() => fs.rmSync(home, { recursive: true, force: true }))
  const real = path.join(fs.realpathSync.native(home), 'real')
  const link = path.join(home, 'link')
  fs.mkdirSync(real)
  fs.symlinkSync(real, link, 'junction')
  // A different conversation may already have created the alias directory.
  fs.mkdirSync(path.join(home, '.claude', 'projects', link.replace(/[^a-zA-Z0-9]/g, '-')), {
    recursive: true,
  })
  const sessionId = randomUUID(),
    checkpoint = randomUUID(),
    use = randomUUID()
  const dir = path.join(home, '.claude', 'projects', real.replace(/[^a-zA-Z0-9]/g, '-'))
  fs.mkdirSync(dir, { recursive: true })
  const row = (uuid, parentUuid, part) => ({
    uuid,
    parentUuid,
    cwd: real,
    sessionId,
    type: 'assistant',
    message: { content: [part] },
  })
  const records = [
    row(use, null, { type: 'tool_use', id: 'grep', name: 'Grep', input: { pattern: 'x' } }),
    row(checkpoint, use, { type: 'text', text: 'done' }),
  ]
  fs.writeFileSync(
    path.join(dir, sessionId + '.jsonl'),
    records.map((r) => JSON.stringify(r)).join('\n') + '\n',
  )
  const rows = [{ own: true, checkpoint }]
  const [{ work }] = await restoreWork({ provider: 'claude', sessionId, cwd: link }, rows, {
    HOME: home,
  })
  assert.equal(work.length, 1)
})
test('A late history response preserves the live turn and does not resurrect trimmed rows', () => {
  const chat = {
    messages: [
      { own: true, checkpoint: 'saved' },
      { own: true, checkpoint: 'current' },
    ],
  }
  const row = { id: 'same', kind: 'read', title: 'Read', running: true, detail: 'live' }
  updateWork(chat, row)
  const restored = ['saved', 'current', 'trimmed'].map((checkpoint) => ({
    checkpoint,
    work: [{ ...row, running: false, detail: checkpoint }],
  }))
  mergeWork(chat, restored)
  finishWork(chat, 'idle')
  assert.equal(chat.messages.length, 2)
  assert.equal(chat.messages[0].work[0].detail, 'saved')
  assert.equal(chat.messages[1].work[0].detail, 'live')
  assert.equal(chat.messages[1].work[0].interrupted, 'Stopped')
})
