// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { createGitHub } = require('../github.cjs')
const { reference, webUrl } = require('../github-links.cjs')
const url = 'https://github.com/o/r/pull/7'

test('Claude tracks matching successful Bash results once, ignoring unrelated links and errors', (t) => {
  const { claude } = require('../claude.cjs')
  const calls = [],
    events = []
  const rpc = claude(
    { stdin: { writable: true, write: (s) => calls.push(JSON.parse(s)) } },
    { input: 'Hi' },
    (e) => events.push(e),
    assert.fail,
    require('../chat.cjs').parse,
  )
  t.after(rpc.dispose)
  rpc.receive({
    type: 'control_response',
    response: { request_id: calls[0].request_id, subtype: 'success' },
  })
  for (const id of ['ok', 'error', 'other']) {
    rpc.receive({
      type: 'assistant',
      message: {
        content: [
          {
            id,
            type: 'tool_use',
            name: 'Bash',
            input: { command: id === 'other' ? 'gh pr view' : 'gh pr create' },
          },
        ],
      },
    })
    const result = {
      type: 'user',
      message: {
        content: [
          {
            type: 'tool_result',
            tool_use_id: id,
            is_error: id === 'error',
            content: [
              {
                type: 'text',
                text: url + '?token=secret\n' + url + '\nhttps://github.com/o/r/issues/3',
              },
            ],
          },
        ],
      },
    }
    rpc.receive(result)
    rpc.receive(result)
  }
  assert.deepEqual(
    events.filter((e) => e.pulls),
    [{ pulls: [url] }],
  )
})

test('Only well-formed references enter GitHub CLI requests', () => {
  for (const invalid of [
    'file:///tmp/a',
    'javascript:alert(1)',
    'https://user:pwd@github.com/o/r/issues/1',
  ])
    assert.equal(webUrl(invalid), undefined)
  for (const invalid of [
    'https://github.com/../r/pull/1',
    url + 'x',
    'https://github.com/o/r/pull/0',
    'https://github.com/o/r/pull/-2',
    'https://github.com/o/r/pull/7evil',
  ])
    assert.equal(reference(invalid), undefined)
  assert.equal(reference(url + '/files#diff').endpoint, 'repos/o/r/pulls/7')
  assert.equal(reference('https://github.com/o/r/issues/19?x=1').short, 'o/r#19')
})

test('Lookups share in-flight and recent results, expire, and cap concurrent commands', async () => {
  let time = 0,
    running = 0,
    peak = 0,
    requests = 0
  const github = createGitHub(
    async () => {
      requests++
      peak = Math.max(peak, ++running)
      await new Promise((resolve) => setImmediate(resolve))
      running--
      return JSON.stringify({ title: 'Fix it', state: 'open' })
    },
    () => time,
  )
  await Promise.all(Array.from({ length: 12 }, () => github.describe(url)))
  await github.describe(url)
  assert.equal(requests, 1)
  time += 301000
  await Promise.all([
    github.describe(url),
    ...[8, 9, 10].map((n) => github.describe('https://github.com/o/r/pull/' + n)),
  ])
  assert.equal(requests, 5)
  assert.equal(peak, 2)
})
test('Chat tooltips share canonical GitHub keys, and ordinary links make no API requests', async () => {
  let calls = 0
  const github = createGitHub(async (file, args) => {
    calls++
    assert.equal(file, 'gh')
    assert.equal(args[2], 'github.com')
    return JSON.stringify({
      title: 'Fix it',
      user: { login: 'dev' },
      state: 'open',
      merged: args[3].includes('pulls'),
    })
  })
  assert.equal(await github.describe('https://example.org'), null)
  for (const suffix of ['', '#issuecomment-1', '/files'])
    assert.equal(
      await github.describe(url + suffix),
      'Pull request o/r#7 · Merged · Fix it · by dev',
    )
  assert.equal(
    await github.describe('https://github.com/o/r/issues/7'),
    'Issue o/r#7 · Open · Fix it · by dev',
  )
  assert.equal(calls, 2)
})
