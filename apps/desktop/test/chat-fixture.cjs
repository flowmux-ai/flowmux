// SPDX-License-Identifier: GPL-3.0-or-later
// Isolated UI tests never invoke a real provider. Exercise stdin and JSONL over a child process.
if (require.main === module) {
  if (!process.argv.includes('app-server')) process.exit(2)
  const send = (e) => console.log(JSON.stringify(e))
  let allowed = false,
    interrupted = false,
    initialized = false,
    attached = false
  let threadId = 'test-session'
  const branchId = 'bbbbbbbb-aaaa-4444-8888-dddddddddddd',
    turnId = 'test-turn'
  const event = (method, params, id) =>
    send({ method, params: { threadId, turnId, ...params }, id })
  require('node:readline')
    .createInterface({ input: process.stdin })
    .on('line', (line) => {
      const { method, params, id, result } = JSON.parse(line)
      if (method === 'initialize') {
        if (initialized) process.exit(4)
        initialized = true
        send({ id, result: {} })
      } else if (method === 'skills/list') {
        send({
          id,
          result: {
            data: [
              {
                skills: [
                  { name: 'notes', path: '/fixture/SKILL.md', description: 'Check project notes' },
                ],
              },
            ],
          },
        })
      } else if (method === 'thread/compact/start') {
        send({ id, result: {} })
        event('thread/compacted', { turnId: 'compact' })
      } else if (
        method === 'review/start' &&
        params.delivery === 'inline' &&
        params.target.instructions === 'Check tests'
      ) {
        send({ id, result: { turn: { id: 'review' }, reviewThreadId: 'review-only' } })
        const info = { threadId: 'review-only', turnId: 'review' }
        event('item/completed', {
          ...info,
          item: { type: 'exitedReviewMode', review: 'Reviewed tests.' },
        })
        event('turn/completed', { ...info, turn: { id: 'review', status: 'completed' } })
      } else if (
        method === 'thread/goal/set' &&
        params.objective === '테스트 확인' &&
        params.origin === 'user'
      ) {
        const goal = { objective: params.objective, status: 'active' }
        send({ id, result: { goal } })
        event('turn/started', { turnId: 'auto', turn: { id: 'auto' } })
        event('thread/goal/updated', { turnId: 'auto', goal: { ...goal, status: 'complete' } })
        event('item/completed', {
          turnId: 'auto',
          item: { type: 'agentMessage', text: 'All tests passed.' },
        })
        event('turn/completed', { turnId: 'auto', turn: { id: 'auto', status: 'completed' } })
      } else if (
        method === 'turn/start' &&
        params.input[0].text === '$notes 오늘' &&
        params.input[1]?.path === '/fixture/SKILL.md'
      ) {
        send({ id, result: { turn: { id: 'skill' } } })
        event('item/completed', {
          turnId: 'skill',
          item: { type: 'agentMessage', text: 'Notes checked.' },
        })
        event('turn/completed', { turnId: 'skill', turn: { id: 'skill', status: 'completed' } })
      } else if (method === 'thread/fork' && params.threadId === threadId)
        send({
          id,
          result: {
            thread: {
              id:
                params.lastTurnId === turnId
                  ? 'cccccccc-aaaa-4444-8888-dddddddddddd'
                  : 'bbbbbbbb-aaaa-4444-8888-dddddddddddd',
            },
          },
        })
      else if (method === 'thread/resume' && [threadId, branchId].includes(params.threadId)) {
        threadId = params.threadId
        if (attached) process.exit(5)
        attached = true
        send({ id, result: { thread: { id: threadId } } })
      } else if (method === 'turn/steer') {
        const extra = params.input[0].text
        if (
          !params.clientUserMessageId ||
          params.threadId !== threadId ||
          !['test-turn', 'pending'].includes(params.expectedTurnId)
        )
          process.exit(7)
        if (extra === 'drop connection') process.exit(8)
        if (extra === 'reject steer')
          return send({ id, error: { code: -32000, message: 'Turn refused this message' } })
        if (extra === 'late acknowledgement' || extra === 'wrong turn') {
          event('item/completed', {
            turnId: 'pending',
            item: { type: 'agentMessage', text: 'Final response' },
          })
          event('turn/completed', {
            turnId: 'pending',
            turn: { id: 'pending', status: 'completed' },
          })
        }
        setTimeout(
          () =>
            send({
              id,
              result: { turnId: extra === 'wrong turn' ? 'other' : params.expectedTurnId },
            }),
          250,
        )
      } else if (method === 'turn/start' && params.input[0].text?.endsWith('Wait for Stop')) {
        send({ id, result: { turn: { id: 'pending' } } })
        event(
          'item/commandExecution/requestApproval',
          { turnId: 'pending', command: 'Get-Date' },
          110,
        )
      } else if (
        method === 'turn/interrupt' &&
        params.threadId === threadId &&
        params.turnId === 'pending'
      ) {
        interrupted = true
        send({ id, result: {} })
        event('turn/completed', {
          turnId: 'pending',
          turn: { id: 'pending', status: 'interrupted' },
        })
      } else if (method === 'turn/start' && params.input[0].text === 'Exit during request') {
        process.exit(6)
      } else if (method === 'turn/start' && params.input[0].text?.endsWith('Later message')) {
        const turnId = 'later'
        event('turn/completed', { turn: { id: 'test-turn', status: 'completed' } })
        event('item/completed', {
          turnId: 'test-turn',
          item: { type: 'agentMessage', text: 'Discard stale event' },
        })
        send({ id, result: { turn: { id: turnId } } })
        event('thread/tokenUsage/updated', {
          turnId,
          tokenUsage: {
            last: { totalTokens: 40527 },
            total: { inputTokens: 41000, outputTokens: 43 },
            modelContextWindow: 200000,
          },
        })
        const text =
          'Later response' +
          (allowed ? ' · Session approval retained' : '') +
          (interrupted ? ' · Interrupted' : '')
        event('item/completed', { turnId, item: { type: 'agentMessage', text } })
        event('turn/completed', { turnId, turn: { id: turnId, status: 'completed' } })
      } else if (method === 'thread/start') {
        if (attached) process.exit(5)
        attached = true
        send({ id, result: { thread: { id: threadId } } })
      } else if (method === 'turn/start' && params.input[0].text === 'Parent prompt') {
        send({ id, result: { turn: { id: turnId } } })
        event('item/commandExecution/requestApproval', { command: 'Get-Date' }, 88)
      } else if (id === 88 && result?.decision === 'decline') {
        event('item/completed', { item: { type: 'agentMessage', text: 'Parent response' } })
        event('turn/completed', { turn: { id: turnId, status: 'completed' } })
      } else if (
        method === 'turn/start' &&
        params.input[0].text === '별도 질문' &&
        params.input[1]?.type === 'localImage' &&
        /[a-f0-9]{32}\.png$/.test(params.input[1].path) &&
        require('node:fs').existsSync(params.input[1].path) &&
        threadId === branchId
      ) {
        send({ id, result: { turn: { id: turnId } } })
        event('item/completed', { item: { type: 'agentMessage', text: 'Independent reply' } })
        event('turn/completed', { turn: { id: turnId, status: 'completed' } })
      } else if (
        method === 'turn/start' &&
        params.input.length === 2 &&
        params.input.every((i) => i.type === 'localImage' && require('node:fs').existsSync(i.path))
      ) {
        send({ id, result: { turn: { id: 'images' } } })
        event('item/completed', {
          turnId: 'images',
          item: { type: 'agentMessage', text: 'Received images only' },
        })
        event('turn/completed', { turnId: 'images', turn: { id: 'images', status: 'completed' } })
      } else if (method === 'turn/start' && params.input[0].text === '한글 입력') {
        send({ id, result: { turn: { id: turnId } } })
        event('item/started', {
          item: { id: 'a', type: 'commandExecution', command: 'Get-Location' },
        })
        event(
          'item/commandExecution/requestApproval',
          {
            itemId: 'a',
            command: 'Get-Location',
            availableDecisions: ['accept', 'acceptForSession', 'decline'],
          },
          100,
        )
        event('item/started', {
          item: { id: 'b', type: 'fileChange', changes: [{ path: 'hello.md', diff: '+ example' }] },
        })
        event('item/fileChange/requestApproval', { itemId: 'b' }, 101)
      } else if (id === 100 && ['accept', 'acceptForSession'].includes(result?.decision)) {
        allowed = result.decision === 'acceptForSession'
        event('serverRequest/resolved', { requestId: 100 })
      } else if (id === 101 && result?.decision === 'decline') {
        event(
          'item/tool/requestUserInput',
          {
            questions: [
              {
                id: 'name',
                question: 'Which shell?',
                options: [
                  { label: 'PowerShell', description: 'Windows default' },
                  { label: 'Bash' },
                ],
              },
              { id: 'private', question: 'Private answer', isSecret: true },
            ],
          },
          102,
        )
      } else if (
        id === 102 &&
        result?.answers?.name?.answers?.[0] === 'PowerShell' &&
        result?.answers?.private?.answers?.[0] === 'local-only-test'
      ) {
        event('item/agentMessage/delta', { delta: '## Flowmux desktop' })
        event('item/completed', {
          item: {
            type: 'agentMessage',
            text: '## Flowmux desktop integration test\n\n**Ready** · 한글 입력\n\n```powershell\nGet-Location\n```',
          },
        })
        for (let i = 0; i < 2; i++)
          event('thread/tokenUsage/updated', {
            tokenUsage: {
              last: { inputTokens: 100, outputTokens: 12, totalTokens: 112 },
              total: { inputTokens: 100, outputTokens: 12 },
              modelContextWindow: 1024,
            },
          })
        event('turn/completed', { turn: { id: turnId, status: 'completed' } })
      } else if (method !== 'initialized') process.exit(3)
    })
} else
  module.exports = (provider, args) =>
    require('node:child_process').spawn(
      process.execPath,
      [provider === 'claude' ? require.resolve('./claude-fixture.cjs') : __filename, ...args],
      {
        env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' },
        windowsHide: true,
      },
    )
