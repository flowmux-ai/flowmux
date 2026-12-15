// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { chatEnv, program } = require('../chat.cjs')

test('A chat does not inherit the launching terminal or agent context', () => {
  const env = chatEnv('gemini', {
    PATH: '/bin',
    FLOWMUX_PANE_ID: 'p',
    FLOWMUX_SURFACE_ID: 's',
    FLOWMUX_SOCKET_PATH: '/tmp/gtk.sock',
    FLOWMUX_CHAT_ID: 'parent',
    FLOWMUX_CLI_TOKEN: 'parent-token',
    FLOWMUX_DESKTOP_CLI_TOKEN: 'host-token',
    CLAUDECODE: '1',
  })
  assert.deepEqual(env, { PATH: '/bin', FLOWMUX_CHAT_SESSION: '1', NO_BROWSER: 'true' })
  assert.equal(chatEnv('codex', {}).NO_BROWSER, undefined)
})

test('Windows chats find .cmd shims on PATH and run them through cmd.exe', (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-chat-bin-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const npm = path.join(root, 'npm dir')
  const exe = path.join(root, 'exe')
  fs.mkdirSync(npm)
  fs.mkdirSync(exe)
  fs.writeFileSync(path.join(npm, 'gemini.cmd'), '')
  fs.writeFileSync(path.join(exe, 'gemini.exe'), '')
  const env = { PATH: ['relative', `"${npm}"`, exe].join(path.delimiter) }
  assert.deepEqual(program('gemini', true, env), {
    file: path.join(npm, 'gemini.cmd'),
    shell: true,
  })
  assert.deepEqual(program('gemini', true, { PATH: exe }), {
    file: path.join(exe, 'gemini.exe'),
    shell: false,
  })
  assert.deepEqual(program('gemini', false, env), { file: 'gemini' })
  assert.deepEqual(program('missing', true, env), { file: 'missing' })
})

test('Access chosen before a chat starts reaches the agent as GTK sets it', () => {
  const { argumentsFor } = require('../chat.cjs')
  const { accessPolicy } = require('../codex.cjs')
  const mode = (args) => args[args.indexOf('--permission-mode') + 1]
  assert.equal(mode(argumentsFor('claude', null, { access: 'acceptEdits' })), 'acceptEdits')
  const full = argumentsFor('claude', null, { access: 'bypassPermissions' })
  assert.equal(mode(full), 'bypassPermissions')
  assert.ok(full.includes('--allow-dangerously-skip-permissions'))
  assert.equal(
    mode(argumentsFor('claude', null, { plan: true, access: 'bypassPermissions' })),
    'plan',
  )
  assert.ok(!argumentsFor('claude', null).includes('--permission-mode'))
  assert.throws(() => argumentsFor('claude', null, { access: 'full-access' }), /Invalid access/)
  assert.throws(() => argumentsFor('gemini', null, { access: '-rf; x' }), /Invalid access/)
  assert.deepEqual(accessPolicy({}, '/w'), accessPolicy({ access: 'workspace' }, '/w'))
  assert.equal(accessPolicy({ plan: true }, '/w').sandboxPolicy.type, 'readOnly')
  assert.deepEqual(accessPolicy({ access: 'full-access' }, '/w'), {
    sandboxPolicy: { type: 'dangerFullAccess' },
    approvalPolicy: 'never',
  })
  assert.equal(accessPolicy({ access: 'read-only' }, '/w').sandboxPolicy.type, 'readOnly')
  assert.equal(
    accessPolicy({ access: 'full-access', plan: true }, '/w').sandboxPolicy.type,
    'readOnly',
  )
  const workspace = accessPolicy({ access: 'workspace' }, '/w')
  assert.deepEqual(workspace.sandboxPolicy.writableRoots, ['/w'])
  assert.equal(workspace.approvalPolicy, 'on-request')
})
