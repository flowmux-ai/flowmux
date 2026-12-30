// SPDX-License-Identifier: GPL-3.0-or-later
// Isolated UI tests never invoke a real provider. Exercise stdin and JSONL over a child process.
if (require.main === module) {
  if (!process.argv.includes('app-server')) process.exit(2)
  const send = (e) => console.log(JSON.stringify(e))
  let allowed = false,
    interrupted = false,
    initialized = false,
    attached = false
  let threadId = process.env.FLOWMUX_TEST_WORK
    ? '27e52cf3-2a51-4d44-a526-4bf3a30210ae'
    : 'test-session'
  if (process.env.FLOWMUX_BENCH_LAYOUT === 'scale') threadId = require('node:crypto').randomUUID()
  if (process.env.FLOWMUX_TEST_CHAT_ISOLATION && process.env.FLOWMUX_SURFACE_ID) {
    threadId = process.env.FLOWMUX_SURFACE_ID
    require('node:fs').writeFileSync(
      require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, threadId + '.pid'),
      JSON.stringify({ agent: process.pid, host: process.ppid }),
    )
  }
  const branchId = 'bbbbbbbb-aaaa-4444-8888-dddddddddddd',
    turnId = process.env.FLOWMUX_TEST_WORK ? '01a26e6c-13ec-77f3-83cb-156c9a0bd74c' : 'test-turn'
  const event = (method, params, id) =>
    send({ method, params: { threadId, turnId, ...params }, id })
  require('node:readline')
    .createInterface({ input: process.stdin })
    .on('line', async (line) => {
      const { method, params, id, result } = JSON.parse(line)
      if (method === 'initialize') {
        if (initialized) process.exit(4)
        initialized = true
        send({ id, result: {} })
      } else if (method === 'model/list') {
        // Add Chat reads the catalog from a separate, short-lived process.
        send({
          id,
          result: params.cursor
            ? { data: [{ model: 'gpt-hidden', hidden: true }], nextCursor: null }
            : {
                data: [
                  ...Array.from({ length: process.env.FLOWMUX_TEST_SIDE ? 16 : 0 }, (_, i) => ({
                    model: 'fixture-' + i,
                    displayName: 'Model ' + (i + 1),
                  })),
                  {
                    model: 'gpt-test',
                    displayName: 'GPT Test',
                    isDefault: true,
                    supportedReasoningEfforts: [
                      { reasoningEffort: 'low' },
                      { reasoningEffort: 'high' },
                    ],
                    defaultReasoningEffort: 'high',
                    serviceTiers: [{ id: 'priority', name: 'Fast', description: 'Faster replies' }],
                  },
                  { model: 'gpt-mini', displayName: 'GPT Mini', supportedReasoningEfforts: [] },
                ],
                nextCursor: 'page-2',
              },
        })
      } else if (method === 'config/read') {
        // The configured effort and tier, as Codex's CLI starts with them.
        send({ id, result: { config: { model_reasoning_effort: 'low', service_tier: 'fast' } } })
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
        ['테스트 확인', 'Reconnect'].includes(params.objective) &&
        params.origin === 'user'
      ) {
        const goal = { objective: params.objective, status: 'active' }
        send({ id, result: { goal } })
        event('turn/started', { turnId: 'auto', turn: { id: 'auto' } })
        if (goal.objective === 'Reconnect') {
          event('thread/tokenUsage/updated', {
            turnId: 'auto',
            tokenUsage: {
              last: { totalTokens: 150 },
              total: { inputTokens: 100, outputTokens: 50 },
              modelContextWindow: 1000,
            },
          })
          event('item/started', { turnId: 'auto', item: { type: 'commandExecution', id: 'scan', command: 'Get-Date' } })
          return event('item/commandExecution/requestApproval', { turnId: 'auto', command: 'Get-Date' }, 89)
        }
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
      } else if (method === 'turn/start' && params.input[0].text === 'Rewind example') {
        const turnId = 'second-turn'
        send({ id, result: { turn: { id: turnId } } })
        if (process.env.FLOWMUX_TEST_WORK)
          event('item/completed', { turnId, item: {
            id: 'edit', type: 'fileChange',
            changes: [{ path: 'edit.txt', diff: '@@ -1 +1 @@\n-before\n+after\n' }],
          } })
        event('item/completed', { turnId, item: { type: 'agentMessage', text: 'Second response' } })
        event('turn/completed', { turnId, turn: { id: turnId, status: 'completed' } })
      } else if (method === 'turn/start' && params.input[0].text === 'Reach limit') {
        send({ id, result: { turn: { id: turnId } } })
        send({
          method: 'account/rateLimits/updated',
          params: {
            rateLimits: {
              primary: { usedPercent: 100, resetsAt: Date.now() + 3000 },
            },
          },
        })
        event('turn/completed', {
          turn: { id: turnId, status: 'failed', error: { message: 'Out of quota' } },
        })
      } else if (
        method === 'turn/start' &&
        threadId !== branchId &&
        params.input[0].text === 'Continue from where you stopped.'
      ) {
        send({ id, result: { turn: { id: turnId } } })
        event('item/completed', { item: { type: 'agentMessage', text: 'Resumed after reset' } })
        event('turn/completed', { turn: { id: turnId, status: 'completed' } })
      } else if (method === 'turn/start' && params.input[0].text === 'Oversized file') {
        send({ id, result: { turn: { id: turnId } } })
        event('item/started', {
          item: {
            id: 'large',
            type: 'fileChange',
            changes: [{ path: 'big.txt', diff: '+' + 'x'.repeat(34000) }],
          },
        })
        event('item/fileChange/requestApproval', { itemId: 'large' }, 120)
      } else if (id === 120 && result?.decision === 'accept') {
        event('item/completed', { item: { type: 'agentMessage', text: 'Large file allowed' } })
        event('turn/completed', { turn: { id: turnId, status: 'completed' } })
      } else if (method === 'turn/start' && params.input[0].text === 'Check workspace') {
        send({ id, result: { turn: { id: turnId } } })
        const shot = require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'preview (1).png')
        event('item/completed', { item: { type: 'imageView', id: 'shot', path: shot } })
        event('item/completed', { item: { type: 'imageGeneration', id: 'plot',
          savedPath: 'plot.png', revisedPrompt: '한글 [차트]' } })
        event('item/started', {
          item: {
            type: 'commandExecution',
            id: 'scan',
            command: 'Get-Content README.md',
            commandActions: [{ type: 'read' }],
          },
        })
        event('item/commandExecution/outputDelta', {
          turnId: 'stale',
          itemId: 'scan',
          delta: 'incorrect turn',
        })
        event('item/commandExecution/outputDelta', { itemId: 'scan', delta: 'Flowmux project' })
        event('item/commandExecution/requestApproval', { command: 'npm install' }, 91)
      } else if (id === 91 && result?.decision === 'decline') {
        event('item/completed', { item: { id: 'scan', type: 'commandExecution', exitCode: 0 } })
        event('item/completed', {
          item: {
            id: 'docs',
            type: 'fileChange',
            changes: [
              {
                path: 'README.md',
                diff: '--- a/README.md\n+++ b/README.md\n@@ -1,2 +1,2 @@\n # Flowmux\n- Setup\n+ Getting started',
              },
            ],
          },
        })
        event('item/completed', {
          item: {
            id: 'test',
            type: 'commandExecution',
            command: 'npm test',
            exitCode: 1,
            aggregatedOutput: 'Missing <script>test</script> entry',
          },
        })
        event('item/completed', {
          item: { type: 'agentMessage', text: 'README.md updated. The test command failed.' },
        })
        event('turn/completed', { turn: { id: turnId, status: 'completed' } })
      } else if (method === 'turn/start' && params.input[0].text === 'Retry connection') {
        send({ id, result: { turn: { id: 'pending' } } })
        event('error', {
          turnId: 'pending',
          willRetry: true,
          error: {
            message: 'Reconnecting... waiting for network',
            codexErrorInfo: { responseStreamDisconnected: { httpStatusCode: null } },
          },
        })
      } else if (method === 'turn/start' && params.input[0].text?.endsWith('Wait for Stop')) {
        send({ id, result: { turn: { id: 'pending' } } })
        if (process.env.FLOWMUX_TEST_WORK) {
          const pending = { turnId: 'pending', itemId: 'summary' }
          event('turn/plan/updated', { ...pending, plan: [{ step: 'Check files', status: 'inProgress' }] })
          event('item/started', { ...pending, item: { type: 'reasoning', id: 'summary' } })
          event('item/reasoning/textDelta', { ...pending, delta: 'hidden content' })
          event('item/reasoning/summaryTextDelta', { ...pending, delta: 'Checking ' })
          event('item/reasoning/summaryTextDelta', { ...pending, delta: 'the build' })
          event('item/started', {
            turnId: 'pending',
            item: { type: 'commandExecution', id: 'scan', command: 'npm run watch' },
          })
        }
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
      } else if (method === 'turn/start' && params.input[0].text?.includes('Check PR links ')) {
        const port = params.input[0].text.match(/Check PR links (\d+)$/)[1]
        send({ id, result: { turn: { id: turnId } } })
        for (const exitCode of [1, 0, 0]) {
          event('item/completed', {
            turnId,
            item: {
              type: 'commandExecution',
              command: 'gh pr create',
              status: 'completed',
              exitCode,
              aggregatedOutput:
                'PRIVATE_TOOL_OUTPUT\nhttps://github.com/flowmux-ai/flowmux/pull/' +
                (exitCode ? 13 : 16) +
                '\n',
            },
          })
        }
        const text = [
          '| 항목 | 관련 링크 |',
          '| --- | --- |',
          '| 작업 내역 | [Sidebar fix](https://github.com/flowmux-ai/flowmux/pull/16)<br>[Local preview](\u200chttp://127.0.0.1:' + port + '/preview) |',
          '| 참고 자료 | https://example.org/docs<br/><a href="https://example.org/search?q=1&amp;p=2">검색</a> |',
          '| 문법 | `<br>`<BR />두 번째 줄 |',
          '',
          '<script>bad()</script> <img src=x onerror=bad()> <a href="javascript:bad()">bad</a>',
        ].join('\n')
        event('item/completed', { turnId, item: { type: 'agentMessage', text } })
        event('turn/completed', { turnId, turn: { id: turnId, status: 'completed' } })
      } else if (
        method === 'turn/start' &&
        threadId === branchId &&
        ['GTK prompt', 'Continue from where you stopped.'].includes(params.input[0].text)
      ) {
        const retry = params.input[0].text === 'GTK prompt'
        if (
          retry &&
          (params.input.length !== 2 ||
            params.input[1].type !== 'localImage' ||
            !require('node:fs').existsSync(params.input[1].path))
        )
          process.exit(10)
        if (!retry && params.input.length !== 1) process.exit(11)
        const turnId = retry ? 'retry' : 'continue'
        send({ id, result: { turn: { id: turnId } } })
        event('item/completed', {
          turnId,
          item: {
            type: 'agentMessage',
            text: retry ? 'Retry with image received' : 'Continuation received',
          },
        })
        event('turn/completed', { turnId, turn: { id: turnId, status: 'completed' } })
      } else if (process.env.FLOWMUX_TEST_CHAT_ISOLATION && method === 'turn/start' && params.input[0].text === 'Exceed memory') {
        send({ id, result: { turn: { id: turnId } } })
        // A bounded MCP stand-in. The UI test verifies the scope limit first.
        require('node:child_process').execFileSync('/usr/bin/python3',
          ['-I', '-c', 'import signal; signal.alarm(2); bytearray(144 * 1024**2)'],
          { timeout: 3000, killSignal: 'SIGKILL' })
        process.exit(8)
      } else if (method === 'turn/start' && params.input[0].text?.endsWith('Later message')) {
        if (process.env.FLOWMUX_TEST_CHAT_CLI) await require('./chat-cli-ui.cjs').probe(threadId)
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
        const stream = process.env.FLOWMUX_BENCH_LAYOUT === 'scale' ? Array(512).fill('token ') : []
        for (const delta of stream) event('item/agentMessage/delta', { turnId, delta })
        const text =
          stream.join('') + 'Later response' +
          (allowed ? ' · Session approval retained' : '') +
          (interrupted ? ' · Interrupted' : '')
        event('item/completed', { turnId, item: { type: 'agentMessage', text } })
        event('turn/completed', { turnId, turn: { id: turnId, status: 'completed' } })
      } else if (method === 'thread/start') {
        if (attached) process.exit(5)
        attached = true
        send({ id, result: { thread: { id: threadId } } })
      } else if (process.env.FLOWMUX_TEST_SWITCH && method === 'turn/start') {
        const text = params.input[0].text
        require('./agent-switch-ui.cjs').record('codex', text, threadId,
          params.input.filter(item => item.type === 'localImage' && require('node:fs').existsSync(item.path)).length)
        if (text.endsWith('Disconnect')) return process.exit(3)
        send({ id, result: { turn: { id: turnId } } })
        event('item/commandExecution/requestApproval', { command: 'Get-Date' }, 88)
      } else if (method === 'turn/start' && params.input[0].text === 'Parent prompt') {
        if (process.env.FLOWMUX_TEST_SIDE) require('node:assert/strict').equal(params.model, 'gpt-test')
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
      } else if (id === 101 && ['decline', 'accept'].includes(result?.decision)) {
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
  module.exports = (provider, args, options, launch = require('node:child_process').spawn) => {
    if (
      options?.env?.CLINE_TOOL_APPROVAL_DIR ||
      /(?:^|[\\/])cline(?:\.exe)?$/i.test(provider) ||
      (args[0]?.includes('node_modules') && ['--help', '--acp'].includes(args[1]))
    ) {
      const start = args[0]?.includes('node_modules') ? 1 : 0
      return require('./cline-fixture.cjs')(provider, args.slice(start), options, launch)
    }
    const base = require('node:path')
      .basename(String(provider).replace(/^"+|"+$/g, ''))
      .replace(/\.(?:exe|cmd|bat)$/i, '')
      .toLowerCase()
    return launch(
      process.execPath,
      [
        base === 'claude'
          ? require.resolve('./claude-fixture.cjs')
          : ['gemini', 'opencode', 'agy'].includes(base)
            ? require.resolve('./acp-fixture.cjs')
            : __filename,
        ...args,
      ],
      {
        env: { ...(options?.env || process.env), ELECTRON_RUN_AS_NODE: '1' },
        windowsHide: true,
      },
    )
  }
