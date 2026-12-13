// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { createGitHub, originRepo } = require('../github.cjs')
const { reference, webUrl } = require('../github-links.cjs')
const path = require('node:path')
const url = 'https://github.com/o/r/pull/7'
const base = { number: 7, headRefName: 'topic', isDraft: false, state: 'OPEN', url }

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

test('Only explicit GitHub remotes and well-formed references enter GitHub CLI requests', () => {
  for (const remote of [
    'https://github.com/o/r.git',
    'git@github.com:o/r',
    'ssh://git@github.com/o/r.git/',
  ])
    assert.equal(originRepo(remote), 'o/r')
  for (const invalid of [
    'https://github.com.evil/o/r',
    'https://a:b@github.com/o/r',
    'ssh://user@server/r',
    'git@github.com:../x',
  ])
    assert.equal(originRepo(invalid), undefined)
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

function command(result, branch = () => base.headRefName) {
  return async (file, args) => {
    if (file === 'git') return args.includes('symbolic-ref') ? branch() : 'git@github.com:o/r.git'
    assert.equal(file, 'gh')
    assert.deepEqual(args.slice(0, 5), ['pr', 'view', 'topic', '--repo', 'github.com/o/r'])
    return JSON.stringify(result)
  }
}
test('Linked PR states match GTK and stale responses cannot label another branch', async () => {
  for (const [data, state] of [
    [base, 'open'],
    [{ ...base, state: 'CLOSED' }, 'closed'],
    [{ ...base, state: 'MERGED' }, 'merged'],
    [{ ...base, isDraft: true }, 'draft'],
  ])
    assert.deepEqual(await createGitHub(command(data)).linked(__dirname), { number: 7, state })
  for (const data of [
    { ...base, number: 8 },
    { ...base, url: 'https://github.com/other/r/pull/7' },
    { ...base, headRefName: 'other' },
    { ...base, state: 'INVALID' },
  ])
    assert.equal(await createGitHub(command(data)).linked(__dirname), null)
  const branches = ['topic', 'another']
  assert.equal(await createGitHub(command(base, () => branches.shift())).linked(__dirname), null)
})
test('Missing CLI, detached HEAD and non-GitHub projects leave metadata empty without error', async () => {
  for (const run of [
    async () => {
      throw Error('not signed in')
    },
    async () => '',
    async () => '/local/path',
  ]) {
    const calls = []
    const github = createGitHub((file, args) => {
      calls.push(file)
      return run(args)
    })
    assert.equal(await github.linked(__dirname), null)
    assert.ok(!calls.includes('gh'))
  }
  const missing = createGitHub(async (file, args) => {
    if (file === 'gh') throw Error('not signed in')
    return command(base)(file, args)
  })
  assert.equal(await missing.linked(__dirname), null)
  assert.equal(await missing.describe(url), null)
})
test('Lookups share in-flight and recent results, expire, and cap concurrent commands', async () => {
  let time = 0,
    running = 0,
    peak = 0,
    requests = 0
  const github = createGitHub(
    async (file, args) => {
      if (file === 'gh') {
        requests++
        peak = Math.max(peak, ++running)
        await new Promise((resolve) => setImmediate(resolve))
        running--
      }
      return command(base)(file, args)
    },
    () => time,
  )
  await Promise.all(Array.from({ length: 12 }, () => github.linked(__dirname)))
  await github.linked(__dirname)
  assert.equal(requests, 1)
  time += 31000
  await Promise.all([
    github.linked(__dirname),
    ...['a', 'b', 'c'].map((dir) => github.linked(path.join(__dirname, dir))),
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
