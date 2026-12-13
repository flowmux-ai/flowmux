// SPDX-License-Identifier: GPL-3.0-or-later
const send = (e) => console.log(JSON.stringify(e))
const original = 'aaaa0000-aaaa-4444-8888-dddddddddddd'
const isFork = process.argv.includes('--fork-session')
const session_id = isFork ? process.argv[process.argv.indexOf('--session-id') + 1] : original
const request = (request_id, tool_name, input) =>
  send({
    type: 'control_request',
    request_id,
    request: { subtype: 'can_use_tool', tool_name, input },
  })
const result = () =>
  send({
    type: 'result',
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
            commands: [
              { name: 'help', description: 'Show available commands', builtin: true },
              { name: 'team:notes', description: 'Summarize project notes', argumentHint: 'topic' },
              { name: 'side', description: 'Shadowed command' },
            ],
          },
        },
      })
    } else if (event.type === 'user' && event.message.content[0].text === 'Linux도 확인해 주세요') {
      if (event.session_id !== session_id) process.exit(4)
    } else if (event.type === 'user') {
      send({ type: 'system', subtype: 'init', session_id })
      const text = event.message.content[0].text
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
      if (request_id === 'q' && r?.updatedInput?.answers?.['Which platforms?'] === 'Windows, Linux')
        return
      if (request_id === 'p' && r?.behavior === 'deny') return
      if (request_id === 'c' && r?.behavior === 'allow' && r?.updatedInput.command === 'pwd')
        return result()
      process.exit(3)
    }
  })
