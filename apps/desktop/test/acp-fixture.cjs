// SPDX-License-Identifier: GPL-3.0-or-later
// Minimal ACP agent for tests: no network, no credentials.
const { createInterface } = require('node:readline')
const path = require('node:path')
const write = (x) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...x }) + '\n')
const update = (sessionId, u) =>
  write({ method: 'session/update', params: { sessionId, update: u } })
let serial = 1000,
  model = 'm1',
  mode
const waits = new Map()
const ask = (method, params) =>
  new Promise((resolve) => {
    const id = ++serial
    waits.set(id, resolve)
    write({ id, method, params })
  })
const options = () => [
  {
    id: 'model',
    category: 'model',
    currentValue: model,
    options: [
      { value: 'm1', name: 'M1' },
      { value: 'm2', name: 'M2' },
      ...(process.env.FLOWMUX_TEST_ORCHESTRATOR
        ? [
            { value: 'gemini-pro-orchestrator-neon', name: 'Orchestrator (Neon)' },
            { value: 'gemini-pro-orchestrator', name: 'Orchestrator (Carbon)' },
            { value: 'gemini-4-neon', name: 'Gemini 4 Neon' },
            { value: 'gemini-4-carbon', name: 'Gemini 4 Carbon' },
            { value: 'gemini-4-hydrogen', name: 'Gemini 4 Hydrogen' },
          ]
        : []),
    ],
  },
  ...(process.env.FLOWMUX_TEST_ORCHESTRATOR
    ? [
        {
          id: 'thought_level',
          category: 'thought_level',
          currentValue: 'high',
          options: [{ value: 'high', name: 'High' }],
        },
      ]
    : []),
]
let cancel
createInterface({ input: process.stdin }).on('line', async (line) => {
  const { id, method, params, result } = JSON.parse(line)
  if (!method) return waits.get(id)?.(result)
  const sid = params?.sessionId
  if (method === 'initialize')
    return write({
      id,
      result: {
        protocolVersion: 1,
        agentCapabilities: { loadSession: true, promptCapabilities: { image: true } },
      },
    })
  if (method === 'session/new')
    return write({
      id,
      result: {
        sessionId:
          process.env.FLOWMUX_TEST_ORCHESTRATOR || path.basename(params.cwd).startsWith('acp-opaque-')
            ? 'acp.session:1'
            : 'acp-session-1',
        ...(process.env.FLOWMUX_TEST_ORCHESTRATOR
          ? {
              models: {
                availableModels: ['Neon', 'Carbon', 'Hydrogen'].flatMap((name) =>
                  ['High', 'Low'].map((level) => ({
                    name: 'Gemini 4 ' + name + ' (' + level + ')',
                  })),
                ),
              },
            }
          : {}),
        configOptions: options(),
        ...(path.basename(params.cwd).startsWith('acp-yolo')
          ? { modes: { currentModeId: 'yolo', availableModes: [{ id: 'yolo', name: 'YOLO' }] } }
          : {}),
        ...(path.basename(params.cwd).startsWith('acp-modes')
          ? {
              modes: {
                currentModeId: (mode = 'default'),
                availableModes: [
                  { id: 'default', name: 'Default' },
                  { id: 'plan', name: 'Plan' },
                ],
              },
            }
          : {}),
      },
    })
  if (method === 'session/load') {
    update(sid, { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'old' } })
    return write({ id, result: { configOptions: options() } })
  }
  if (method === 'session/set_config_option') {
    model = params.value
    return write({ id, result: { configOptions: options() } })
  }
  if (method === 'session/set_mode') {
    mode = params.modeId
    return write({ id, result: {} })
  }
  if (method === 'session/cancel') return cancel?.()
  if (method !== 'session/prompt') return write({ id, error: { code: -32601, message: method } })
  if (process.env.FLOWMUX_TEST_ORCHESTRATOR) {
    const roles = JSON.parse(process.argv[3]).orchestrator
    if (
      process.argv[2] !== '--settings' ||
      process.argv[4] !== 'acp' ||
      model !== 'gemini-pro-orchestrator' ||
      roles.planner !== 'Gemini 4 Carbon (Low)' ||
      roles.executor !== 'Gemini 4 Neon (High)'
    )
      process.exit(9)
  }
  const text = params.prompt.find((p) => p.type === 'text')?.text || ''
  const images = params.prompt.filter((p) => p.type === 'image').length
  const say = (t) =>
    update(sid, { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: t } })
  if (text === 'image results') {
    const picture = bytes => ({ type: 'image', mimeType: 'image/png', data: bytes.toString('base64') })
    say('Before image')
    update(sid, { sessionUpdate: 'agent_message_chunk', content: picture(require('./local-image.cjs').png) })
    say('After image')
    update(sid, { sessionUpdate: 'tool_call', toolCallId: 'shot', title: 'Screenshot' })
    update(sid, {
      sessionUpdate: 'tool_call_update', toolCallId: 'shot', status: 'completed',
      content: [{ type: 'content', content: picture(require('node:fs').readFileSync(require.resolve('../dist/flowmux.png'))) }],
    })
    return write({ id, result: { stopReason: 'end_turn' } })
  }
  if (text === 'large reply') {
    say('한'.repeat(2 * 1024 * 1024) + ' 끝')
    return write({ id, result: { stopReason: 'end_turn' } })
  }
  if (text === 'revised plan') {
    for (const status of ['pending', 'in_progress', 'completed'])
      update(sid, { sessionUpdate: 'plan', entries: [{ content: 'Read files', status }] })
    say('Plan updated')
    return write({ id, result: { stopReason: 'end_turn' } })
  }
  if (text === 'slow') {
    cancel = () => write({ id, result: { stopReason: 'cancelled' } })
    return
  }
  // The agent changes its own mode and model, as Gemini's plan mode can.
  if (text === 'switch') {
    mode = 'plan'
    model = 'm2'
    update(sid, { sessionUpdate: 'current_mode_update', currentModeId: mode })
    update(sid, { sessionUpdate: 'config_option_update', configOptions: options() })
    say('Switched')
    return write({ id, result: { stopReason: 'end_turn' } })
  }
  if (
    ['permission', 'oversized permission', 'fallback permission', 'empty permission'].includes(text)
  ) {
    const rawInput = { path: 'a.txt', content: 'x'.repeat(34000) }
    update(sid, {
      sessionUpdate: 'tool_call',
      toolCallId: 'c1',
      title: 'Write file',
      kind: 'edit',
      status: 'pending',
      ...(text === 'fallback permission' ? { rawInput } : {}),
    })
    const answer = await ask('session/request_permission', {
      sessionId: sid,
      toolCall: {
        toolCallId: 'c1',
        title: 'Write file',
        ...(['fallback permission', 'empty permission'].includes(text)
          ? {}
          : { rawInput: text === 'oversized permission' ? rawInput : { path: 'a.txt' } }),
      },
      options: [
        { optionId: 'yes', name: 'Allow once', kind: 'allow_once' },
        { optionId: 'always', name: 'Always allow', kind: 'allow_always' },
        { optionId: 'no', name: 'Deny', kind: 'reject_once' },
      ],
    })
    const allowed = answer?.outcome?.optionId === 'yes'
    update(sid, {
      sessionUpdate: 'tool_call_update',
      toolCallId: 'c1',
      status: allowed ? 'completed' : 'failed',
      content: [{ type: 'diff', path: 'a.txt', oldText: null, newText: 'new' }],
    })
    say(allowed ? 'Allowed' : 'Denied')
    return write({ id, result: { stopReason: 'end_turn' } })
  }
  say('Hello ')
  say('ACP ' + model + ' ' + process.pid + (images ? ' image' : '') + (mode ? ' ' + mode : ''))
  update(sid, { sessionUpdate: 'usage_update', used: 50, size: 1000 })
  update(sid, {
    sessionUpdate: 'available_commands_update',
    availableCommands: [
      { name: 'review', description: 'review changes\nmore detail', input: { hint: '[commit]' } },
      { description: 'missing name' },
    ],
  })
  const usage = { inputTokens: 111, outputTokens: text === 'again' ? -1 : 22 }
  write({ id, result: { stopReason: 'end_turn', usage } })
})
