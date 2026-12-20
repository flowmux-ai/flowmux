// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const path = require('node:path')
const os = require('node:os')
const { execFile } = require('node:child_process')
const { promisify } = require('node:util')
const { setTimeout: delay } = require('node:timers/promises')
const { profileHost } = require('../daemon.cjs')
const run = promisify(execFile)

test(
  'Unix tmux swarm CLI creates, targets, writes, captures and retires real shell panes offline',
  {
    skip: process.platform === 'win32',
    timeout: 30000,
  },
  async (t) => {
    const folder = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-tmux-'))
    const profile = profileHost(folder)
    const cli =
      process.env.FLOWMUX_TEST_CLI || path.resolve(__dirname, '../../../target/debug/flowmuxctl')
    const shims = path.join(folder, 'flowmux', 'shims')
    await fs.mkdir(shims, { recursive: true })
    // Use the real swarm wrapper without installing anything in the user's home.
    const source = await fs.readFile(
      path.resolve(__dirname, '../../../crates/flowmux-cli/src/hook_install.rs'),
      'utf8',
    )
    const script = source.match(/pub fn tmux_shim_script\(\) -> String \{\s*r#"([\s\S]*?)"#/)[1]
    await fs.writeFile(path.join(shims, 'tmux'), script, { mode: 0o755 })
    await fs.symlink(cli, path.join(shims, 'flowmuxctl'))
    const env = {
      ...process.env,
      HOME: folder,
      XDG_DATA_HOME: folder,
      FLOWMUX_DESKTOP_SHELL: '/bin/bash',
      FLOWMUX_SOCKET_PATH: path.join(path.dirname(profile.control), 'origin'),
    }
    for (const name of Object.keys(env)) {
      if (
        name.startsWith('FLOWMUX_') &&
        !['FLOWMUX_DESKTOP_HOST', 'FLOWMUX_DESKTOP_SHELL', 'FLOWMUX_SOCKET_PATH'].includes(name)
      )
        delete env[name]
    }
    let state,
      failure,
      written = 0,
      detached = false
    const host = profile.connect(
      folder,
      (event) => {
        if (event.spaces) state = event
        if (event.error) failure = event.error
        if (event.written) written++
        if (event.bytes) host.send({ op: 'ack', id: event.id })
      },
      () => {},
      env,
    )
    t.after(async () => {
      const cleanup = detached
        ? profileHost(folder).connect(
            folder,
            () => {},
            () => {},
            env,
          )
        : host
      await cleanup.close()
      await fs.rm(folder, { recursive: true, force: true })
    })
    async function until(fn) {
      for (let i = 0; i < 150; i++) {
        if (failure) throw Error(failure)
        if (await fn()) return
        await delay(30)
      }
      throw Error('Timed out waiting for tmux shell state')
    }
    await until(() => state)
    const original = state.current
    const invoke = async (...args) =>
      (
        await run(cli, ['--socket', env.FLOWMUX_SOCKET_PATH, 'tmux-compat', '--', ...args], {
          env,
          cwd: folder,
          timeout: 5000,
        })
      ).stdout
    const tmux = (...args) => invoke('-L', 'claude-swarm-test', ...args)
    await assert.rejects(tmux('has-session', '-t', 'claude-swarm'), /no such session/)
    const pane = (
      await tmux(
        'new-session',
        '-d',
        '-s',
        'claude-swarm',
        '-n',
        'swarm-view',
        '-P',
        '-F',
        '#{pane_id}',
        '--',
        'cat',
      )
    ).trim()
    assert.match(pane, /^[0-9a-f-]{36}$/)
    await tmux('has-session', '-t', 'claude-swarm')
    await tmux(
      'send-keys',
      '-t',
      pane,
      "tmux -L claude-swarm-test has-session -t claude-swarm && printf 'WRAPPER_%s\\n' OK",
      'Enter',
    )
    await until(async () => (await tmux('capture-pane', '-p', '-t', pane)).includes('WRAPPER_OK'))
    assert.equal(written, 0, 'tmux writes must not release renderer input credits')
    host.detach()
    detached = true
    await assert.rejects(tmux('new-session', '-s', 'claude-swarm'), /duplicate session/)
    assert.equal(
      await tmux('list-windows', '-t', 'claude-swarm', '-F', '#{window_name}'),
      'swarm-view\n',
    )
    const second = (
      await tmux('split-window', '-d', '-t', pane, '-h', '-P', '-F', '#{pane_id}')
    ).trim()
    assert.notEqual(second, pane)
    assert.deepEqual(
      (await tmux('list-panes', '-t', 'claude-swarm:swarm-view', '-F', '#{pane_id}'))
        .trim()
        .split('\n'),
      [pane, second],
    )
    await tmux('select-pane', '-t', second, '-T', 'disposable worker')
    await tmux('set-option', '-p', '-t', second, 'remain-on-exit', 'failed')
    await tmux('select-layout', '-t', 'claude-swarm', 'tiled')
    await assert.rejects(
      invoke('-L', 'claude-swarm-other', 'kill-pane', '-t', second),
      /another tmux socket/,
    )
    await tmux('respawn-pane', '-k', '-t', second, '--', "printf 'TMUX_%s\\n' RESPAWN")
    await until(async () =>
      (await tmux('capture-pane', '-p', '-t', second)).includes('TMUX_RESPAWN'),
    )
    await tmux('send-keys', '-t', second, "printf 'TMUX_%s\\n' INPUT", 'Enter')
    await until(async () => (await tmux('capture-pane', '-p', '-t', second)).includes('TMUX_INPUT'))
    const tree = JSON.parse(
      (
        await run(cli, ['--socket', env.FLOWMUX_SOCKET_PATH, '--json', 'tree'], {
          env,
          timeout: 5000,
        })
      ).stdout,
    ).tree
    assert(tree.workspaces.some((w) => w.id === original))
    assert.equal(
      tree.workspaces.find((w) => w.name === 'claude-swarm-test').panes[1].tabs[0].title,
      'disposable worker',
    )
    await assert.rejects(tmux('capture-pane', '-p', '-S', '-100', '-t', second), /Unsupported/)
    await assert.rejects(tmux('unsupported-command'), /unsupported tmux subcommand/)
    await tmux('kill-pane', '-t', second)
    assert.equal((await tmux('list-panes', '-t', 'claude-swarm')).trim(), pane)
    await tmux('kill-pane', '-t', pane)
    await assert.rejects(tmux('has-session', '-t', 'claude-swarm'), /no such session/)
    await tmux('new-session', '-s', 'claude-swarm')
    const legacy = (
      await tmux('new-window', '-t', 'claude-swarm', '-n', 'teammate-shell', '-P')
    ).trim()
    assert.match(legacy, /^[0-9a-f-]{36}$/)
    await tmux('attach-session', '-t', 'claude-swarm')
    await tmux('kill-server')
    await assert.rejects(tmux('has-session', '-t', 'claude-swarm'), /no such session/)
  },
)
