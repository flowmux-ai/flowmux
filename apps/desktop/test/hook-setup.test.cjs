// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const fsp = require('node:fs/promises')
const path = require('node:path')
const { createRequire } = require('node:module')
const { EventEmitter } = require('node:events')
const { PassThrough } = require('node:stream')
const vm = require('node:vm')
const { windowsHooks, trust } = require('../hook-setup.cjs')
const { windowsCommand } = require('../hook-command.cjs')
const events = require('../dist/hook-events.json')
const cli = 'C:\\Program Files\\Flowmux\\flowmuxctl.exe'
function windowsModule(name, replacements = {}) {
  const file = path.resolve(__dirname, '..', name + '.cjs')
  const local = createRequire(file)
  const module = { exports: {} }
  vm.runInNewContext(
    fs.readFileSync(file, 'utf8'),
    {
      module,
      process: { platform: 'win32' },
      Buffer,
      setTimeout,
      clearTimeout,
      require: (name) => replacements[name] || local(name),
    },
    { filename: file },
  )
  return module.exports
}
function home(t) {
  const dir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-hook-test-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  return dir
}
test('Windows matcher setup preserves extensions, unrelated settings and stable hook positions', () => {
  for (const agent of ['claude', 'codex', 'gemini']) {
    const { name, matcher } = events[agent][0]
    const user = {
      type: 'command',
      command: 'user-command --log flowmux-hook.log',
      async: true,
      enabled: false,
    }
    const doc = {
      notification: { enabled: false },
      hooks: {
        [name]: [
          {
            matcher,
            futureGroup: 42,
            hooks: [
              user,
              {
                type: 'command',
                command: windowsCommand(cli, agent, 'old'),
                futureField: { keep: true },
                enabled: false,
                async: true,
                commandWindows: 'obsolete',
              },
              user,
            ],
          },
        ],
      },
    }
    windowsHooks(doc, agent, cli)
    const group = doc.hooks[name][0]
    assert.deepEqual(group.hooks[0], user)
    assert.deepEqual(group.hooks[2], user)
    assert.equal(group.futureGroup, 42)
    assert.deepEqual(group.hooks[1].futureField, { keep: true })
    assert.equal(group.hooks[1].enabled, false)
    assert.equal(group.hooks[1].async, undefined)
    assert.equal(group.hooks[1].commandWindows, undefined)
    assert.deepEqual(doc.notification, { enabled: false })
    const before = JSON.stringify(doc)
    assert.equal(JSON.stringify(windowsHooks(doc, agent, cli)), before)
  }
})
test('Windows commands quote spaces and metacharacters without accepting expansion or relative paths', () => {
  assert.equal(
    windowsCommand('C:\\A & B (test)\\flowmuxctl.exe', 'codex', 'stop'),
    '"C:/A & B (test)/flowmuxctl.exe" hooks codex stop',
  )
  assert.equal(
    windowsCommand('\\\\server\\share name\\flowmuxctl.exe', 'codex', 'stop'),
    '"//server/share name/flowmuxctl.exe" hooks codex stop',
  )
  for (const bad of [
    'flowmuxctl.exe',
    'C:flowmuxctl.exe',
    'C:\\bad%PATH%\\flowmuxctl.exe',
    'C:\\bad!name\\flowmuxctl.exe',
    'C:\\bad"name\\flowmuxctl.exe',
    'C:\\bad\nname\\flowmuxctl.exe',
    'C:\\bad$(cmd)\\flowmuxctl.exe',
    'C:\\bad`cmd`\\flowmuxctl.exe',
  ])
    assert.throws(() => windowsCommand(bad, 'codex', 'stop'), /Unsupported CLI path/)
})
test('Windows installation backs up only changed settings and leaves trust configuration untouched', async (t) => {
  const dir = home(t)
  const tool = windowsModule('hook-setup', {
    'node:fs/promises': {
      ...fsp,
      stat: (file) => (file === cli ? Promise.resolve({ isFile: () => true }) : fsp.stat(file)),
    },
  })
  for (const agent of ['claude', 'codex', 'gemini']) {
    const target = path.join(dir, agent)
    fs.mkdirSync(target)
    const name = agent === 'codex' ? 'hooks.json' : 'settings.json'
    const original = JSON.stringify({
      theme: 'user',
      hooks: { FutureEvent: [{ hooks: [{ command: 'user' }] }] },
    })
    fs.writeFileSync(path.join(target, name), original)
    const config =
      '# keep trust\n[features]\nhooks = true\n[projects."C:/project"]\ntrust_level = "untrusted"\n'
    fs.writeFileSync(path.join(target, 'config.toml'), config)
    const files = agent === 'codex' ? [name, 'config.toml'] : [name]
    const result = await tool.install(agent, target, dir, { PATH: '' }, cli, files)
    assert.equal(result.skipped, false)
    assert.equal(result.backups.length, 1)
    assert.equal(fs.readFileSync(result.backups[0], 'utf8'), original)
    assert.equal(fs.readFileSync(path.join(target, 'config.toml'), 'utf8'), config)
    const installed = JSON.parse(fs.readFileSync(path.join(target, name), 'utf8'))
    assert.equal(installed.theme, 'user')
    assert.equal(installed.hooks.FutureEvent[0].hooks[0].command, 'user')
    assert.equal(
      (await tool.install(agent, target, dir, { PATH: '' }, cli, files)).backups.length,
      0,
    )
  }
  const missing = path.join(dir, 'missing-gemini')
  assert.equal(
    (await tool.install('gemini', missing, dir, { PATH: '' }, cli, ['settings.json'])).skipped,
    true,
  )
  assert.equal(fs.existsSync(missing), false)
})
test('Windows setup refuses disabled and invalid settings before creating backups', async (t) => {
  const dir = home(t)
  const tool = windowsModule('hook-setup', {
    'node:fs/promises': {
      ...fsp,
      stat: (file) => (file === cli ? Promise.resolve({ isFile: () => true }) : fsp.stat(file)),
    },
  })
  for (const doc of [
    { disableAllHooks: true },
    { hooksConfig: { enabled: false } },
    { hooks: [] },
    { hooks: false },
    { hooks: null },
    { hooks: { Stop: null } },
  ]) {
    const raw = JSON.stringify(doc)
    fs.writeFileSync(path.join(dir, 'hooks.json'), raw)
    await assert.rejects(
      tool.install('codex', dir, dir, {}, cli, ['hooks.json']),
      /disabled|Invalid/,
    )
    assert.equal(fs.readFileSync(path.join(dir, 'hooks.json'), 'utf8'), raw)
    assert.deepEqual(fs.readdirSync(dir), ['hooks.json'])
  }
  fs.writeFileSync(path.join(dir, 'hooks.json'), '{}')
  const config = '["features"] # decision\n"hooks" = false\n'
  fs.writeFileSync(path.join(dir, 'config.toml'), config)
  await assert.rejects(
    tool.install('codex', dir, dir, {}, cli, ['hooks.json', 'config.toml']),
    /explicitly disabled/,
  )
  assert.equal(fs.readFileSync(path.join(dir, 'config.toml'), 'utf8'), config)
  assert.deepEqual(fs.readdirSync(dir).sort(), ['config.toml', 'hooks.json'])
})
test('Windows diagnostics remain read-only and distinguish disabled entries and missing executables', async (t) => {
  const dir = home(t)
  let present = true
  const check = windowsModule('team-check', {
    'node:fs': {
      ...fs,
      statSync: (file) => {
        if (file === cli.replaceAll('\\', '/')) {
          if (!present) throw Error('missing')
          return { isFile: () => true }
        }
        return fs.statSync(file)
      },
    },
    'node:path': {
      ...path,
      isAbsolute: (file) => path.isAbsolute(file) || path.win32.isAbsolute(file),
    },
  })
  const roots = new Map(
    ['Claude Code', 'Gemini CLI', 'Antigravity CLI (agy)'].map((name) => [name, dir]),
  )
  const file = path.join(dir, 'hooks.json')
  const doc = windowsHooks({}, 'codex', cli)
  const raw = JSON.stringify(doc)
  fs.writeFileSync(file, raw)
  const diagnose = async () =>
    (await check.diagnose(dir, { PATH: '', CODEX_HOME: dir }, roots)).Codex
  assert.match(await diagnose(), /entries found.*Trust and loading not checked/)
  present = false
  assert.match(await diagnose(), /need setup/)
  present = true
  doc.hooks.Stop[0].hooks[0].enabled = false
  fs.writeFileSync(file, JSON.stringify(doc))
  assert.match(await diagnose(), /need setup/)
  fs.writeFileSync(file, raw)
  const config = '["features"] # user decision\n"hooks" = false\n'
  fs.writeFileSync(path.join(dir, 'config.toml'), config)
  assert.match(await diagnose(), /explicitly disabled/)
  assert.equal(fs.readFileSync(path.join(dir, 'config.toml'), 'utf8'), config)
  assert.equal(fs.readFileSync(file, 'utf8'), raw)
})
test('Codex trust check counts only unique enabled and trusted Flowmux events', () => {
  const rows = events.codex.map(({ name, action }) => ({
    eventName: name,
    command: windowsCommand(cli, 'codex', action),
    enabled: true,
    trustStatus: 'trusted',
  }))
  for (const status of ['untrusted', 'modified', 'unknown']) {
    assert.match(
      trust([{ ...rows[0], trustStatus: status }, ...rows.slice(1)]),
      /9\/10.*Review \/hooks/,
    )
  }
  assert.match(trust([{ ...rows[0], enabled: false }, ...rows.slice(1)]), /9\/10/)
  assert.match(trust([...rows, rows[0]]), /9\/10/)
  assert.match(trust(rows), /10\/10/)
})
test('Codex trust verification launches Windows shims and kills the child tree without granting trust', async () => {
  const child = new EventEmitter()
  child.stdin = new PassThrough()
  child.stdout = new PassThrough()
  const requests = []
  child.stdin.on('data', (line) => {
    const request = JSON.parse(line)
    requests.push(request)
    if (request.id === 1)
      queueMicrotask(() => child.stdout.write(JSON.stringify({ id: 1, result: {} }) + '\n'))
    if (request.id === 2)
      queueMicrotask(() =>
        child.stdout.write(
          JSON.stringify({ id: 2, result: { data: [{ cwd: 'C:/project', hooks: [] }] } }) + '\n',
        ),
      )
  })
  let killed = false
  const tool = windowsModule('hook-setup', {
    './chat.cjs': {
      program: (name, win, env) => {
        assert.equal(name, 'codex')
        assert.equal(win, true)
        assert.equal(env.Path, 'isolated')
        return { file: 'C:\\Program Files\\node\\codex.cmd', shell: true }
      },
      killChild: (actual, shell) => {
        assert.equal(actual, child)
        assert.equal(shell, true)
        killed = true
      },
    },
    'node:child_process': {
      spawn: (file, args, options) => {
        assert.equal(file, '"C:\\Program Files\\node\\codex.cmd"')
        assert.equal(args.join(' '), 'app-server')
        assert.equal(options.shell, true)
        assert.equal(options.cwd, 'C:/project')
        return child
      },
    },
  })
  assert.match(await tool.verify({ Path: 'isolated' }, 'C:/project'), /0\/10.*Review/)
  assert.equal(killed, true)
  assert.deepEqual(
    requests.map((request) => request.method),
    ['initialize', 'initialized', 'hooks/list'],
  )
})

test('Windows plugin setup uses the shared OpenCode and Cline events and respects disabled plugins', async (t) => {
  const dir = home(t)
  const load = (...parts) => fs.readFileSync(path.join(dir, ...parts), 'utf8')
  const setup = windowsModule('hook-setup', {
    'node:fs/promises': {
      ...fsp,
      stat: (file) => (file === cli ? Promise.resolve({ isFile: () => true }) : fsp.stat(file)),
    },
  })
  const install = (provider, ...parts) =>
    setup.install(provider, path.join(dir, ...parts), dir, { PATH: '' }, cli, [])
  fs.writeFileSync(path.join(dir, 'tui.json'), '{"theme":"local","plugin":["other"]}')
  const first = await install('opencode')
  assert.equal(first.backups.length, 1)
  assert.deepEqual(JSON.parse(load('tui.json')), {
    theme: 'local',
    plugin: ['other', './flowmux-session-tui.js'],
  })
  assert.equal((await install('opencode')).backups.length, 0)
  const source = load('plugins', 'flowmux-session.js')
  assert.ok(source.includes(JSON.stringify(cli)))
  const plugin = await import(
    'data:text/javascript;base64,' + Buffer.from(source).toString('base64')
  )
  assert.equal(plugin.id, 'flowmux-session')
  assert.equal(typeof plugin.server, 'function')
  await install('cline', 'hooks')
  assert.equal(fs.readdirSync(path.join(dir, 'hooks')).length, 7)
  const script = load('hooks', 'TaskStart.cjs')
  const calls = []
  vm.runInNewContext(script, {
    require: () => ({ spawnSync: (...args) => calls.push(args) }),
    console: { log: (value) => calls.push(value) },
  })
  assert.equal(calls[0][0], cli)
  assert.equal(calls[0][1].join(' '), 'hooks cline turn-start')
  assert.equal(calls[0][2].stdio[0], 'inherit')
  assert.equal(calls[1], '{"cancel":false}')
  fs.writeFileSync(path.join(dir, 'hooks', 'TaskError.cjs'), 'user script')
  await assert.rejects(install('cline', 'hooks'), /unmanaged/)
  assert.equal(load('hooks', 'TaskError.cjs'), 'user script')
  const installAgy = () => install('antigravity', 'plugins', 'flowmux')
  fs.writeFileSync(path.join(dir, 'config.json'), '{"plugins":{"flowmux":{"enabled":false}}}')
  await assert.rejects(installAgy(), /disabled/)
  assert.equal(fs.existsSync(path.join(dir, 'plugins', 'flowmux')), false)
  fs.writeFileSync(path.join(dir, 'config.json'), '{}')
  await installAgy()
  const hooks = JSON.parse(load('plugins', 'flowmux', 'hooks.json')).flowmux
  assert.equal(hooks.PostToolUse[0].hooks[0].command, windowsCommand(cli, 'antigravity', 'running'))
  assert.equal((await installAgy()).backups.length, 0)
})

test('Desktop hook maintenance retains third-party handlers and makes a restorable backup', async (t) => {
  const dir = home(t)
  const { inspectHooks } = require('../windows-hooks.cjs')
  const spec = { slug: 'codex', dir, files: ['hooks.json'] }
  const target = path.join(dir, 'hooks.json')
  const doc = windowsHooks({}, 'codex', cli)
  doc.hooks.SessionStart[0].hooks.push({ type: 'command', command: 'user-command' })
  const before = JSON.stringify(doc)
  fs.writeFileSync(target, before)
  assert.equal((await inspectHooks(spec, cli, false)).present, true)
  const result = await inspectHooks(spec, cli, true)
  assert.equal(fs.readFileSync(result.backups[0], 'utf8'), before)
  assert.deepEqual(JSON.parse(fs.readFileSync(target)).hooks.SessionStart[0].hooks, [
    { type: 'command', command: 'user-command' },
  ])
  assert.equal((await inspectHooks(spec, cli, true)).backups.length, 0)
})
