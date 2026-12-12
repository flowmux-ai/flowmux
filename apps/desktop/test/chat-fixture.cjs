// SPDX-License-Identifier: GPL-3.0-or-later
// Isolated UI tests never invoke a real provider. Exercise stdin and JSONL over a child process.
if (require.main === module) {
  const text = require('node:fs').readFileSync(0, 'utf8')
  const emit = (event) => console.log(JSON.stringify(event))
  if (text !== '한글 입력' || !process.argv.includes('--json')) process.exit(2)
  emit({ type: 'thread.started', thread_id: 'test-session' })
  emit({ type: 'item.started', item: { type: 'command_execution', command: 'Get-Location' } })
  emit({
    type: 'item.completed',
    item: {
      type: 'agent_message',
      text: '## Flowmux desktop integration test\n\n**Ready** · 한글 입력\n\n```powershell\nGet-Location\n```',
    },
  })
  emit({ type: 'turn.completed', usage: { input_tokens: 100, output_tokens: 12 } })
} else
  module.exports = (_provider, args) =>
    require('node:child_process').spawn(process.execPath, [__filename, ...args], {
      env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' },
      windowsHide: true,
    })
