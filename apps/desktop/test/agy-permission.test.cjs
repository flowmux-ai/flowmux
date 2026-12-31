// SPDX-License-Identifier: GPL-3.0-or-later
const test = require('node:test')
const assert = require('node:assert/strict')
const { Terminal } = require('@xterm/xterm')
const { agyPermission } = require('../agy-permission.cjs')
const command = require('./agy.cjs')

async function inspect(frame, rows = 24, cols = 90) {
  const term = new Terminal({ cols, rows })
  try {
    await new Promise((done) => term.write(frame, done))
    return agyPermission(term)
  } finally {
    term.dispose()
  }
}

test('agy one-time approvals with and without persistent alternatives', async () => {
  const key = await inspect(command)
  assert.ok(key)
  assert.equal(await inspect(command + 'esc to cancel       Gemini 3.1 Pro'), key)
  assert.notEqual(await inspect(command.replace('pwd', 'ls')), key)
  const ordinary = command.replace('  2. No, cancel', [
    '  2. Yes, and always allow in this conversation for commands that start with ' + 'x'.repeat(40),
    '  3. Yes, and always allow for commands that start with pwd (Persist to settings.json)',
    '  4. No, cancel',
  ].join('\r\n'))
  assert.equal(await inspect(ordinary), key)
  for (const [title, question, yes, no, hint] of [
    ['File access', 'Allow access to this file?', 'Yes, allow access', 'No, deny access', ''],
    ['Create file', 'Allow creation of this file?', 'Yes, allow creation', 'No, deny creation', ' · f full diff'],
    ['Pending edit', 'Accept this file edit?', 'Yes, accept this change', 'No, reject this change', ' · f full diff'],
    ['Tool', 'Grant requested permission?', 'Yes, grant permission', 'No, deny permission', ' · tab Amend'],
  ]) {
    const menu = command
      .replace('Command', title)
      .replace('Run this command?', question)
      .replace('Yes, run command', yes)
      .replace('No, cancel', no)
      .replace(' · tab Amend · ctrl+g edit/expand command', hint)
    assert.ok(await inspect(menu), title)
  }
})

test('repainting the menu is distinct from updating the count for the next command', async () => {
  const frame = command.replace('Command', '● Ran 2 commands (pwd ×2) (ctrl+o to expand)\r\n\r\nCommand')
  const second = await inspect(frame)
  assert.ok(second)
  assert.notEqual(second, await inspect(command))
  assert.equal(await inspect(frame + '\x1b[1;8H'), second)
  const third = await inspect(frame + '\x1b[1;7H3')
  assert.ok(third)
  assert.notEqual(third, second)
  assert.equal(await inspect(frame + '\r\n> draft\x1b[1;8H'), undefined)
})

test('agy MCP tool calls allow only the one-time choice, including wrapped alternatives', async () => {
  const menu = command
    .replace('Command', 'MCP')
    .replace('Requesting permission for:\r\n   pwd', 'local/probe')
    .replace('Run this command?', 'Allow calling this tool?')
    .replace('Yes, run command', 'Yes, allow tool call')
    .replace('  2. No, cancel', [
      "  2. Yes, and always allow tool 'local/probe' in this conversation",
      "  3. Yes, and always allow tool 'local/probe' (Persist to settings.json)",
      '  4. No, deny tool call',
      "  5. No, and always deny tool 'local/probe' in this conversation",
      "  6. No, and always deny tool 'local/probe' (Persist to settings.json)",
    ].join('\r\n'))
    .replace(' · ctrl+g edit/expand command', '')
  assert.ok(await inspect(menu, 28, 40))
  const first = menu.replace('MCP', '● Called 1 MCP tool (local/probe)\r\n\r\nMCP')
  const next = await inspect(first + '\x1b[1;10H2 MCP tools')
  assert.ok(next)
  assert.notEqual(next, await inspect(first))
  assert.equal(await inspect(menu.replace('> 1.', '  1.').replace('  2.', '> 2.')), undefined)
  assert.equal(await inspect(menu.replace('No, deny tool call', 'No, deny permission')), undefined)
})

test('agy can clip the shortcut hint at the right column of a split', async () => {
  const clipped = command.replace('edit/expand command', 'edit/e')
  assert.ok(await inspect(clipped, 19, 42))
  assert.equal(await inspect(clipped, 19, 80), undefined)
  assert.equal(await inspect(clipped.replace('edit/e', 'submit'), 19, 42), undefined)
})

test('a narrow edit menu needs the complete question, wrapped choices and legend', async () => {
  const edit = command
    .replace('Command', 'Pending edit')
    .replace('Run this command?', 'Accept this file edit?')
    .replace('Yes, run command', 'Yes, accept this\r\nchange')
    .replace('No, cancel', 'No, reject this\r\nchange')
    .replace(' · tab Amend · ctrl+g edit/expand command', '\r\n  f full diff')
  assert.ok(await inspect(edit, 24, 24))
  assert.equal(await inspect(edit.replace('file edit?', 'file edit'), 24, 24), undefined)
  assert.equal(await inspect(edit.replace('change', 'always'), 24, 24), undefined)
})

test('normal agy output with a hidden cursor only needs the current line', () => {
  const active = {
    baseY: 5000,
    cursorY: 2,
    getLine(i) {
      assert.equal(i, 5002)
      return { translateToString: () => 'Generating...' }
    },
  }
  const term = {
    modes: { bracketedPasteMode: true },
    _core: { coreService: { isCursorHidden: true } },
    rows: 500,
    buffer: { active },
  }
  assert.equal(agyPermission(term), undefined)
})

test('agy ignores ordinary questions, incomplete, inactive and previously printed menus', async () => {
  for (const frame of [
    command.replace('Command', 'Question'),
    command.replace('Run this command?', 'Trust this folder?'),
    command.replace('Run this command?', 'Allow administrator elevation?'),
    command.replace('Run this command?', 'Allow sandbox bypass for command execution?'),
    command.replace('Yes, run command', 'Yes, and always allow'),
    command.replace('Yes, run command', 'Yes, run command\r\nand always allow'),
    command.replace('No, cancel', 'Yes, run command'),
    command.replace('> 1.', '  1.').replace('  2.', '> 2.'),
    command.replace('tab Amend · ctrl+g edit/expand command', 'enter Select'),
    command.replace('↑/↓', ''),
    command.replace('\x1b[1m', ''),
    command.replace('\x1b[94;1m', ''),
    command.replace('\x1b[?2004h', ''),
    '\x1b[?2026h' + command,
    command + '\x1b[?25h',
    command + '\r\n> ',
    command + '\r\nworking\x1b[A',
  ])
    assert.equal(await inspect(frame), undefined, JSON.stringify(frame))
  assert.equal(await inspect(command, 8), undefined, 'header scrolled into history')
})
