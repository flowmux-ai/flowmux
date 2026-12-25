// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { agentDirectory, chatEnv, program } = require('../chat.cjs')

test('A chat does not inherit the launching terminal or agent context', () => {
  const env = chatEnv('gemini', {
    PATH: '/bin',
    FLOWMUX_PANE_ID: 'p',
    FLOWMUX_SURFACE_ID: 's',
    FLOWMUX_SOCKET_PATH: '/tmp/gtk.sock',
    FLOWMUX_CHAT_ID: 'parent',
    FLOWMUX_CHAT_INSTANCE: 'parent-instance',
    FLOWMUX_HOSTED_SHELL: '1',
    FLOWMUX_CLI_TOKEN: 'parent-token',
    FLOWMUX_DESKTOP_CLI_TOKEN: 'host-token',
    FLOWMUX_BUNDLED_CLI_PATH: '/parent/flowmux',
    CLAUDECODE: '1',
  })
  assert.deepEqual(env, { PATH: '/bin', FLOWMUX_CHAT_SESSION: '1', NO_BROWSER: 'true' })
  assert.equal(chatEnv('codex', {}).NO_BROWSER, undefined)
})

test('A chat receives its own desktop CLI context without inheriting the parent terminal', () => {
  const cliDir = path.delimiter === ';' ? 'C:\\Flowmux\\cli' : '/opt/flowmux/cli'
  const cli = path.join(cliDir, path.delimiter === ';' ? 'flowmux.exe' : 'flowmux')
  const expectedPath = [cliDir, '/bin'].join(path.delimiter)
  const env = chatEnv(
    'agy',
    {
      Path: '/bin',
      FLOWMUX_PANE_ID: 'parent-pane',
      FLOWMUX_SURFACE_ID: 'parent-surface',
      FLOWMUX_WORKSPACE_ID: 'parent-workspace',
      FLOWMUX_SOCKET_PATH: '/tmp/parent.sock',
      FLOWMUX_CLI_TOKEN: 'parent-token',
      FLOWMUX_DESKTOP_CLI_TOKEN: 'host-token',
      FLOWMUX_BUNDLED_CLI_PATH: '/parent/flowmux',
    },
    {
      workspace: 'w-1',
      pane: 'p-1',
      surface: 's-1',
      socket: '\\\\.\\pipe\\flowmux-origin-1234',
      cliToken: 'chat-token',
      cli,
      cliDir,
    },
  )
  assert.deepEqual(env, {
    Path: expectedPath,
    FLOWMUX_CHAT_SESSION: '1',
    FLOWMUX_WORKSPACE_ID: 'w-1',
    FLOWMUX_TAB_ID: 'w-1',
    FLOWMUX_PANE_ID: 'p-1',
    FLOWMUX_SURFACE_ID: 's-1',
    FLOWMUX_SOCKET_PATH: '\\\\.\\pipe\\flowmux-origin-1234',
    FLOWMUX_CLI_TOKEN: 'chat-token',
    FLOWMUX_BUNDLED_CLI_PATH: cli,
  })
  const dedup = chatEnv('agy', { Path: expectedPath }, { cliDir })
  assert.equal(dedup.Path, expectedPath)
})

test('Chat finds a managed Codex and its matching Node outside the desktop PATH', {
  skip: process.platform === 'win32',
}, async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux chat '))
  t.after(() => fs.rmSync(home, { recursive: true, force: true }))
  const bin = path.join(home, '.nvm/versions/node/v23.11.1/bin')
  const shim = path.join(home, 'shims')
  fs.mkdirSync(bin, { recursive: true })
  fs.mkdirSync(shim)
  fs.writeFileSync(path.join(shim, 'codex'), '#!/bin/sh\n# flowmux agent wrapper shim\nexit 1', {
    mode: 0o755,
  })
  fs.writeFileSync(path.join(bin, 'codex'), '#!/usr/bin/env node\nconsole.log("ready")', {
    mode: 0o755,
  })
  const env = { HOME: home, PATH: shim }
  assert.equal(await agentDirectory('codex', env), undefined)
  fs.symlinkSync(process.execPath, path.join(bin, 'node'))
  const agentDir = await agentDirectory('codex', env)
  assert.equal(agentDir, bin)
  const launch = chatEnv('codex', env, { agentDir, cliDir: '/opt/flowmux/cli' })
  assert.equal(launch.PATH, '/opt/flowmux/cli:' + bin + ':' + env.PATH)
  const { execFileSync } = require('node:child_process')
  assert.equal(execFileSync('codex', { env: launch, encoding: 'utf8' }), 'ready\n')
  fs.writeFileSync(path.join(shim, 'codex'), '#!/bin/sh\nexit 0')
  assert.equal(await agentDirectory('codex', env), shim)
})

test('Development chats use the CLI beside their host before an older PATH entry', (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux cli '))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const windows = process.platform === 'win32'
  const { bundledCli } = require('../transport.cjs')
  for (const profile of ['debug', 'release']) {
    const dir = path.join(root, profile)
    fs.mkdirSync(dir)
    const host = path.join(dir, 'flowmux-desktop-host' + (windows ? '.exe' : ''))
    const cli = path.join(dir, windows ? 'flowmux-desktop-ctl.exe' : 'flowmuxctl')
    fs.writeFileSync(cli, '#!/bin/sh\nprintf "%s" "$1"\n', { mode: 0o755 })
    const context = bundledCli(host)
    const env = chatEnv('codex', { PATH: [root, dir].join(path.delimiter) }, context)
    assert.equal(env.FLOWMUX_BUNDLED_CLI_PATH, cli)
    assert.deepEqual(env.PATH.split(path.delimiter), [context.aliasDir, dir, root])
    if (!windows)
      assert.equal(require('node:child_process').execFileSync('flowmux', ['two words'],
        { env, encoding: 'utf8' }), 'two words')
    fs.mkdirSync(path.join(dir, 'cli'))
    const staged = path.join(dir, 'cli', windows ? 'flowmux.exe' : 'flowmuxctl')
    fs.writeFileSync(staged, '')
    assert.equal(bundledCli(host).cli, staged)
  }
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
  // Without a choice the chat shows Ask, whatever the user's own Claude settings say.
  assert.equal(mode(argumentsFor('claude', null)), 'default')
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
