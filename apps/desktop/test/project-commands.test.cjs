// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { load, shellLine } = require('../project-commands.cjs')

test('cmux.json commands become the shell lines GTK types into a terminal', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-cmux-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  assert.equal(load(dir), null)
  fs.writeFileSync(
    path.join(dir, 'cmux.json'),
    `{
      // Comments are ignored, but not inside strings.
      "env": { "Z": "last", "A": "it's" },
      "commands": [
        { "id": "test", "label": "Run tests", "run": ["npm", "test", "// kept"], "cwd": "web",
          "target": "split_down", "confirm": true },
        /* skipped: empty argv */
        { "id": "bad", "label": "Bad", "run": [] },
        { "id": "up", "label": "Up", "run": ["make"], "target": "elsewhere" }
      ]
    }`,
  )
  const commands = load(dir)
  assert.deepEqual(commands.map(({ cwd, env, ...command }, i) => ({
    ...command, line: shellLine(commands[i], 'posix'),
  })), [
    {
      id: 'test',
      label: 'Run tests',
      run: ['npm', 'test', '// kept'],
      confirm: true,
      target: 'split_down',
      line: `cd '${path.join(dir, 'web')}' && env 'A=it'\\''s' 'Z=last' 'npm' 'test' '// kept'`,
    },
    {
      id: 'up',
      label: 'Up',
      run: ['make'],
      confirm: false,
      target: 'focused_pane',
      line: `cd '${dir}' && env 'A=it'\\''s' 'Z=last' 'make'`,
    },
  ])
  fs.writeFileSync(path.join(dir, 'cmux.json'), '{ nope')
  assert.throws(() => load(dir))
})

test('Project commands use the target terminal dialect, including PowerShell 5.1', () => {
  const command = { cwd: "C:\\Dev\\it's [app]", env: [], run: ['npm', 'test'] }
  for (const shell of ['powershell', 'pwsh'])
    assert.equal(shellLine(command, shell),
      "& { Set-Location -LiteralPath 'C:\\Dev\\it''s [app]' -ErrorAction Stop; & 'npm' 'test' }")
  assert.equal(shellLine(command, 'cmd'), 'cd /d "C:\\Dev\\it\'s [app]" && "npm" "test"')
  command.env = [['APP_MODE', "it's $local"]]
  assert.match(shellLine(command, 'pwsh'), /\$env:APP_MODE = 'it''s \$local'; & 'npm' 'test'/)
  assert.match(shellLine(command, 'cmd'), /set "APP_MODE=it's \$local"/)
  assert.throws(() => shellLine(command, 'unknown'), /unavailable/)
  assert.throws(() => shellLine({ ...command, run: ['one\rtwo'] }, 'cmd'), /one terminal line/)
})

test('Windows project commands pass literal arguments and keep env changes local', {
  skip: process.platform !== 'win32',
}, (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "flowmux it's [project] "))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true, maxRetries: 4 }))
  fs.writeFileSync(path.join(dir, 'probe.cjs'),
    "require('fs').writeFileSync('result.json', JSON.stringify([process.env.FM_TEST, ...process.argv.slice(2)]))")
  const cp = require('node:child_process')
  const hasPwsh =
    cp.spawnSync('pwsh.exe', ['-NoProfile', '-Command', 'exit 0'], { windowsHide: true }).error
      ?.code !== 'ENOENT'
  for (const shell of hasPwsh ? ['powershell', 'pwsh', 'cmd'] : ['powershell', 'cmd']) {
    const args = shell === 'cmd' ? ['/d', '/q'] : ['-NoProfile', '-NonInteractive', '-Command', '-']
    const command = { cwd: dir, env: [['FM_TEST', 'a & b']], run: [process.execPath, 'probe.cjs', "it's $one & two"] }
    const line = shellLine(command, shell)
    const check = shell === 'cmd' ? 'echo original=%FM_TEST%' : 'Write-Output "original=$env:FM_TEST"'
    const output = cp.execFileSync(shell + '.exe', args, {
      env: { ...process.env, FM_TEST: 'initial' }, timeout: 15000, encoding: 'utf8',
      input: [line, check, 'exit', ''].join('\r\n'),
    })
    assert.match(output, /original=initial/)
    const result = path.join(dir, 'result.json')
    assert.deepEqual(JSON.parse(fs.readFileSync(result)), ['a & b', "it's $one & two"], shell)
    fs.unlinkSync(result)
  }
})
