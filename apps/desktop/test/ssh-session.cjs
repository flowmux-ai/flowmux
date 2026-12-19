// SPDX-License-Identifier: GPL-3.0-or-later
// The client talks to a private sshd over stdin/stdout, without opening a
// listening port. No user keys, SSH config or shared tmux socket are used.
const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const { execFileSync, spawn } = require('node:child_process')
const { once } = require('node:events')
const readline = require('node:readline')
const path = require('node:path')

module.exports = async function verifySession(app) {
  const sshd = process.env.FLOWMUX_TEST_SSHD
  assert.match(sshd, /^\/[\w./-]+$/)
  const windows = process.platform === 'win32'
  const linux = (...argv) => (windows ? ['wsl.exe', ['--exec', ...argv]] : [argv[0], argv.slice(1)])
  const run = (...argv) =>
    execFileSync(...linux(...argv), {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    }).trim()
  const root = app.folder
  const config_file = path.join(root, 'client config')
  const identity_file = path.join(root, 'private key')
  execFileSync('ssh-keygen', ['-q', '-t', 'ed25519', '-N', '', '-f', identity_file], {
    windowsHide: true,
  })
  const key = (await fs.readFile(identity_file + '.pub', 'utf8')).split(' ').slice(0, 2).join(' ')
  const helper = path.join(__dirname, 'ssh-server.cjs')
  const server = spawn(...linux('node', windows ? run('wslpath', '-a', helper) : helper), {
    stdio: ['pipe', 'pipe', 'inherit'],
    windowsHide: true,
  })
  const done = once(server, 'exit')
  try {
    const lines = readline.createInterface({ input: server.stdout })[Symbol.asyncIterator]()
    server.stdin.write(JSON.stringify({ key, base: process.env.FLOWMUX_TEST_SSH_TMPDIR }) + '\n')
    const {
      cwd,
      root: remote,
      socket,
      user,
      hostKey,
      remote_port,
      port,
    } = JSON.parse((await lines.next()).value)
    const known = path.join(root, 'known_hosts')
    await fs.writeFile(known, (port ? '[127.0.0.1]:' + port : 'test-remote') + ' ' + hostKey)
    // Do not leave WSL holding the Windows profile directory after exit.
    const proxy = windows ? 'wsl.exe --cd / --exec ' : ''
    await fs.writeFile(
      config_file,
      [
        'Host test-remote',
        '  User ' + user,
        '  BatchMode yes',
        '  IdentitiesOnly yes',
        '  IdentityAgent none',
        '  StrictHostKeyChecking yes',
        '  GlobalKnownHostsFile ' + (windows ? 'NUL' : '/dev/null'),
        '  UserKnownHostsFile "' + known.replaceAll('\\', '/') + '"',
        ...(port
          ? ['  HostName 127.0.0.1', '  Port ' + port]
          : ['  ProxyCommand ' + proxy + sshd + ' -i -e -f ' + remote + '/server']),
        '',
      ].join('\n'),
    )
    // macOS has no system tmux for the listener's default PATH.
    const ssh = { host: 'test-remote', identity_file, config_file, cwd, tmux: !port }
    if (app.verifyPorts) return await app.verifyPorts(ssh, remote_port)
    const tmux = (...args) => run('tmux', ...args)
    await app.launch()
    app.send({
      op: 'launch',
      ssh,
    })
    await app.until(() => app.state.spaces.length === 2)
    const id = app.state.spaces[1].root.content.active
    let target = 'flowmux-' + id
    const pane = () =>
      tmux('-S', socket, 'display-message', '-t', target, '-p', '#{pane_pid} #{pane_current_path}')
    const attached = () => {
      try {
        return (
          tmux('-S', socket, 'display-message', '-t', target, '-p', '#{session_attached}') === '1'
        )
      } catch {
        return false
      }
    }
    await app.until(attached)
    const original = pane()
    if (windows && Number.parseFloat(tmux('-V').split(' ')[1]) >= 3.2) {
      const features = tmux(
        '-S',
        socket,
        'list-clients',
        '-t',
        target,
        '-F',
        '#{client_termname} #{client_termfeatures}',
      )
      assert.match(features, /screen-256color .*RGB/)
    }
    assert.equal(original.slice(original.indexOf(' ') + 1), cwd)
    app.send({
      op: 'input',
      id,
      data: 'export FLOWMUX_TEST_KEEP=preserved; printf \'READY_%s\\n\' "$FLOWMUX_TEST_KEEP"\r',
    })
    await app.until(() => app.output.includes('READY_preserved'))
    await app.until(() => app.state.ssh_ready?.includes(id))
    const { ports } = require('../ssh-ports.cjs')
    const retired = [],
      alerts = []
    const forwards = ports(
      root,
      (id) => retired.push(id),
      (err) => alerts.push(err),
    )
    const workspace = app.state.spaces[1].id
    try {
      forwards.update(app.state)
      const [entry] = await forwards.request(workspace, {
        action: 'add',
        remote_port,
        https: false,
      })
      const url = forwards.resolve(workspace, entry.id)
      const response = await fetch(url, { signal: AbortSignal.timeout(6000) })
      assert.match(await response.text(), /Flowmux SSH preview/)
      await assert.rejects(
        forwards.request(workspace, {
          action: 'add',
          remote_port,
          local_port: entry.local_port,
          https: false,
        }),
        /unavailable/,
      )
      assert.equal(
        JSON.stringify(require('../profile.cjs').read(path.join(root, 'ssh-ports.json'))).includes(
          '"local_port":null',
        ),
        true,
      )
      forwards.update({ ...app.state, ssh_ready: [] })
      assert.throws(() => forwards.resolve(workspace, entry.id), /not active/)
      assert.deepEqual(retired, [entry.id])
      assert.deepEqual(alerts, [])
    } finally {
      forwards.close()
    }
    await app.restart()
    assert.ok(!app.state.pids[id])
    await app.until(() => !attached())
    // Round-trip an Electron-created session (hyphenated UUID) through GTK.
    const back = path.join(root, 'back')
    const roundTrip = path.join(root, 'again')
    require('../tools/export-gtk.cjs').exportGtk(root, back)
    require('../tools/import-gtk.cjs').migrate(path.join(back, 'state.json'), roundTrip)
    await app.restart(path.join(roundTrip, 'layout.json'))
    assert.ok(!app.state.pids[id])
    assert.ok(!attached())
    assert.equal(pane(), original)
    app.send({ op: 'reconnectSsh', id })
    await app.until(attached)
    assert.equal(pane(), original)
    app.send({ op: 'input', id, data: 'printf \'AFTER_%s\\n\' "$FLOWMUX_TEST_KEEP"\r' })
    await app.until(() => app.output.includes('AFTER_preserved'))
    await app.until(() => app.state.ssh_ready?.includes(id))
    app.send({ op: 'disconnectSsh', workspace: app.state.spaces[1].id })
    await app.until(() => !app.state.pids[id] && !app.state.ssh_ready)
    await app.until(() => !attached())
    assert.equal(pane(), original)
    // Switch the existing shell to GTK's compact UUID naming convention.
    // Explicit reconnect after restore must attach to that exact session.
    const gtkTarget = 'flowmux-' + id.replaceAll('-', '')
    tmux('-S', socket, 'rename-session', '-t', target, gtkTarget)
    target = gtkTarget
    const snapshot = path.join(root, 'state.json')
    const imported = path.join(root, 'imported')
    const kind = { type: 'ssh_terminal', tmux_session: target, cwd }
    const config = { target: { host: ssh.host, identity_file, config_file }, cwd, tmux: true }
    const paneId = app.state.spaces[1].root.id
    const gtk = {
      id: workspace,
      name: 'Remote',
      location: { type: 'ssh', config },
      surfaces: [
        {
          root_pane: {
            id: paneId,
            kind: 'leaf',
            content: { type: 'tabs', active: id, surfaces: [{ id, kind, title: 'SSH' }] },
          },
        },
      ],
    }
    await fs.writeFile(snapshot, JSON.stringify({ schema_version: 5, workspaces: [gtk] }))
    require('../tools/import-gtk.cjs').migrate(snapshot, imported)
    await app.restart(path.join(imported, 'layout.json'))
    assert.equal(app.state.ssh[id].identity_file, identity_file)
    assert.equal(app.state.ssh[id].config_file, config_file)
    assert.ok(!app.state.pids[id])
    assert.ok(!attached())
    app.send({ op: 'reconnectSsh', id })
    await app.until(() => app.state.ssh_ready?.includes(id))
    await app.until(attached)
    assert.equal(pane(), original)
    app.send({ op: 'input', id, data: 'exit\r' })
    await app.until(() => !app.state.pids[id])
  } finally {
    server.stdin.end()
    await fs.unlink(identity_file)
    assert.equal((await done)[0], 0)
  }
}
