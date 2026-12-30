// SPDX-License-Identifier: GPL-3.0-or-later
const send = (e) => console.log(JSON.stringify(e))
const original = 'aaaa0000-aaaa-4444-8888-dddddddddddd'
const checkpoint = 'bbaa0000-aaaa-4444-8888-dddddddddddd'
const example = (body) =>
  require('node:fs').writeFileSync(
    require('node:path').join(process.env.FLOWMUX_DESKTOP_PROFILE, 'rewind-example.txt'),
    body,
  )
const waiting = new Set(['q', 'p', 'c'])
const isFork = process.argv.includes('--fork-session')
const session_id = isFork ? process.argv[process.argv.indexOf('--session-id') + 1] :
  process.env.FLOWMUX_TEST_SWITCH
    ? process.argv.includes('--resume') ? process.argv[process.argv.indexOf('--resume') + 1] : require('node:crypto').randomUUID()
    : original
const request = (request_id, tool_name, input) =>
  send({
    type: 'control_request',
    request_id,
    request: { subtype: 'can_use_tool', tool_name, input },
  })
const result = (uuid) =>
  send({
    type: 'result',
    uuid,
    session_id,
    result: '한글 응답',
    usage: { input_tokens: 3, output_tokens: 2 },
    modelUsage: { main: { contextWindow: 200000 } },
    total_cost_usd: 0.003,
  })
require('node:readline')
  .createInterface({ input: process.stdin })
  .on('line', (line) => {
    const event = JSON.parse(line)
    if (event.request?.subtype === 'initialize') {
      send({
        type: 'control_response',
        response: {
          request_id: event.request_id,
          subtype: 'success',
          response: {
            models: [
              { value: 'default', displayName: 'Default', supportedEffortLevels: ['low', 'max'] },
              { value: 'haiku', displayName: 'Haiku' },
            ],
            commands: [
              { name: 'help', description: 'Show available commands', builtin: true },
              { name: 'team:notes', description: 'Summarize project notes', argumentHint: 'topic' },
              { name: 'side', description: 'Shadowed command' },
            ],
          },
        },
      })
    } else if (event.request?.subtype === 'rewind_files') {
      const { user_message_id, dry_run } = event.request
      const canRewind =
        user_message_id === checkpoint &&
        process.argv[process.argv.indexOf('--resume') + 1] === original &&
        process.env.CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING === 'true'
      if (canRewind && dry_run === false) example('original')
      send({
        type: 'control_response',
        response: {
          request_id: event.request_id,
          subtype: 'success',
          response: {
            canRewind,
            filesChanged: ['rewind-example.txt'],
            skippedLinks: !dry_run && process.env.FLOWMUX_TEST_REWIND === 'partial' ? 1 : 0,
          },
        },
      })
    } else if (event.request?.subtype === 'get_settings') {
      send({
        type: 'control_response',
        response: {
          request_id: event.request_id,
          subtype: 'success',
          response: { applied: { effort: 'max' } },
        },
      })
    } else if (event.request?.subtype === 'interrupt') {
      send({ type: 'result', session_id, is_error: true, errors: ['Interrupted'] })
    } else if (event.type === 'user' && event.message.content[0].text === 'Hold this turn') {
      send({ type: 'system', subtype: 'init', session_id })
      send({ type: 'stream_event', event: { delta: { type: 'text_delta', text: 'Half an answer' } } })
    } else if (event.type === 'user' && event.message.content[0].text === 'Run in the background') {
      const say = (type, part) => send({ type, message: { content: [part] } })
      send({ type: 'system', subtype: 'init', session_id })
      say('assistant', { type: 'text', text: 'Starting the build.' })
      say('assistant', { type: 'tool_use', id: 'shell', name: 'Bash', input: { command: 'make', run_in_background: true } })
      send({ type: 'system', subtype: 'task_started', task_id: 'shell', tool_use_id: 'shell',
        task_type: 'local_bash', is_backgrounded: true, description: 'Build' })
      say('user', { type: 'tool_result', tool_use_id: 'shell', content: 'Command running in background' })
      send({ type: 'assistant', uuid: checkpoint, message: { content: [{ type: 'text', text: 'Build started' }] } })
      send({ type: 'result', session_id, result: 'Build started' })
    } else if (event.type === 'user' && event.message.content[0].text === 'Linux도 확인해 주세요') {
      if (event.session_id !== session_id) process.exit(4)
    } else if (event.type === 'user') {
      send({ type: 'system', subtype: 'init', session_id })
      const text = event.message.content[0].text
      if (process.env.FLOWMUX_TEST_SWITCH) {
        require('./agent-switch-ui.cjs').record('claude', text, session_id)
        if (text.endsWith('Review now'))
          require('node:assert/strict').equal(process.argv[process.argv.indexOf('--permission-mode') + 1], 'plan')
        if (text.endsWith('Fail to connect'))
          return send({ type: 'result', session_id, is_error: true, result: 'Sign in required' })
        send({ type: 'assistant', uuid: require('node:crypto').randomUUID(),
          message: { content: [{ type: 'text', text: '한글 응답' }] } })
        return result(require('node:crypto').randomUUID())
      }
      if (
        isFork &&
        text === '클로드 질문' &&
        event.message.content[1]?.type === 'image' &&
        event.message.content[1].source.media_type === 'image/png' &&
        event.message.content[1].source.data.startsWith('iVBOR') &&
        process.argv[process.argv.indexOf('--resume') + 1] === original &&
        session_id !== original
      ) {
        result()
      } else if (/^@claude-[0-9a-f]{8} Review$/.test(text)) {
        result()
      } else if (text === 'Rewind fixture' && process.argv.includes('--replay-user-messages')) {
        example('edited')
        const replay = { type: 'user', isReplay: true, session_id, message: event.message }
        send({ ...replay, uuid: original, parent_tool_use_id: 'nested' })
        send({ ...replay, uuid: checkpoint })
        send({ ...replay, uuid: original })
        send({
          type: 'assistant',
          uuid: '126c1265-00fd-47c1-a530-a0b922fc5b46',
          message: { content: [{ type: 'text', text: '한글 응답' }] },
        })
        result()
      } else if (text === 'Summarize files') {
        const tool = (type, part, parent_tool_use_id) =>
          send({ type, message: { content: [part] }, parent_tool_use_id })
        tool('assistant', {
          type: 'tool_use',
          id: 'agent',
          name: 'Agent',
          input: { description: 'Inspect files', subagent_type: 'Explore' },
        })
        tool(
          'assistant',
          { type: 'tool_use', id: 'child', name: 'Grep', input: { pattern: 'shell' } },
          'agent',
        )
        send({
          type: 'stream_event',
          parent_tool_use_id: 'agent',
          event: { delta: { type: 'text_delta', text: 'nested message' } },
        })
        tool(
          'user',
          {
            type: 'tool_result',
            tool_use_id: 'child',
            content: [
              { type: 'image', data: 'binary-data' },
              { type: 'image', source: { type: 'base64', media_type: 'image/png',
                data: require('./local-image.cjs').png.toString('base64') } },
              { type: 'text', text: 'PowerShell' },
            ],
          },
          'agent',
        )
        tool('user', {
          type: 'tool_result',
          tool_use_id: 'agent',
          content: 'Found a terminal setting',
        })
        send({
          type: 'assistant',
          uuid: '126c1265-00fd-47c1-a530-a0b922fc5b46',
          message: { content: [{ type: 'text', text: '한글 응답' }] },
        })
        result()
      } else if (text === 'Oversized file') {
        request('large', 'Write', { file_path: 'big.txt', content: 'x'.repeat(34000) })
      } else if (text === '한글 테스트') {
        send({ type: 'stream_event', event: { delta: { type: 'text_delta', text: '한글' } } })
        result()
      } else if (text.startsWith('Continue this conversation')) {
        send({
          type: 'stream_event',
          event: {
            type: 'message_start',
            message: {
              usage: {
                input_tokens: 3,
                cache_read_input_tokens: 40500,
                cache_creation_input_tokens: 24,
              },
            },
          },
        })
        send({
          type: 'stream_event',
          parent_tool_use_id: 'child',
          event: { type: 'message_start', message: { usage: { input_tokens: 900000 } } },
        })
        request('q', 'AskUserQuestion', {
          questions: [
            {
              question: 'Which platforms?',
              options: [
                { label: 'Windows', description: 'PowerShell' },
                { label: 'Linux', description: 'Bash' },
                { label: 'macOS', description: 'Zsh' },
              ],
              multiSelect: true,
            },
          ],
        })
        request('p', 'ExitPlanMode', {
          plan: '## Verify the terminal\n\n- Check color output\n- Reopen the workspace',
        })
        request('c', 'Bash', { command: 'pwd' })
      } else process.exit(2)
    } else if (event.type === 'control_response') {
      const { request_id, response: r } = event.response
      if (request_id === 'large') {
        if (
          r?.behavior !== 'allow' ||
          r.updatedInput?.content !== 'x'.repeat(34000) ||
          r.updatedPermissions
        )
          process.exit(5)
        return result()
      }
      const valid =
        (request_id === 'q' &&
          r?.updatedInput?.answers?.['Which platforms?'] === 'Windows, Linux') ||
        (request_id === 'p' && r?.behavior === 'deny') ||
        (request_id === 'c' &&
          r?.behavior === 'allow' &&
          r?.updatedInput.command === 'pwd' &&
          !r.updatedPermissions)
      if (!valid || !waiting.delete(request_id)) process.exit(3)
      if (!waiting.size) result('a84f2bae-241c-432f-8898-410d3033d459')
    }
  })
