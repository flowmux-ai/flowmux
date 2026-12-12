// SPDX-License-Identifier: GPL-3.0-or-later
// Isolated UI tests never invoke a real provider. Exercise stdin and JSONL over a child process.
if (require.main === module) {
  if (!process.argv.includes('app-server')) process.exit(2)
  const send = (e) => console.log(JSON.stringify(e))
  const threadId = 'test-session',
    turnId = 'test-turn'
  const event = (method, params, id) =>
    send({ method, params: { threadId, turnId, ...params }, id })
  require('node:readline')
    .createInterface({ input: process.stdin })
    .on('line', (line) => {
      const { method, params, id, result } = JSON.parse(line)
      if (method === 'initialize') send({ id, result: {} })
      else if (method === 'thread/fork' && params.threadId === threadId)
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
      else if (method === 'thread/resume' && params.threadId === threadId)
        send({ id, result: { thread: { id: threadId } } })
      else if (method === 'turn/start' && params.input[0].text === 'Later message') {
        const turnId = 'later'
        send({ id, result: { turn: { id: turnId } } })
        event('item/completed', { turnId, item: { type: 'agentMessage', text: 'Later response' } })
        event('turn/completed', { turnId, turn: { id: turnId, status: 'completed' } })
      } else if (method === 'thread/start') send({ id, result: { thread: { id: threadId } } })
      else if (method === 'turn/start' && params.input[0].text === '한글 입력') {
        send({ id, result: { turn: { id: turnId } } })
        event('item/started', {
          item: { id: 'a', type: 'commandExecution', command: 'Get-Location' },
        })
        event(
          'item/commandExecution/requestApproval',
          { itemId: 'a', command: 'Get-Location', availableDecisions: ['accept', 'decline'] },
          100,
        )
        event('item/started', {
          item: { id: 'b', type: 'fileChange', changes: [{ path: 'hello.md', diff: '+ example' }] },
        })
        event('item/fileChange/requestApproval', { itemId: 'b' }, 101)
      } else if (id === 100 && result?.decision === 'accept') {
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
        event('thread/tokenUsage/updated', {
          tokenUsage: { last: { inputTokens: 100, outputTokens: 12 } },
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
