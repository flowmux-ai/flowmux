// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')
const { profileHost } = require('../daemon.cjs')
const windows = process.platform === 'win32'
test(
  'Detached host drains PTY output, reattaches once and exits on explicit shutdown',
  { timeout: 45000 },
  async (t) => {
    const dir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-life-'))
    const env = { ...process.env }
    delete env.FLOWMUX_DESKTOP_LAYOUT
    let host,
      layout,
      log = '',
      error,
      replays = 0
    function attach() {
      const profile = profileHost(dir)
      host = profile.connect(
        dir,
        (event) => {
          if (event.error) error = event.error
          if (event.spaces) layout = event
          if (event.bytes) {
            log += Buffer.from(event.bytes).toString()
            if (event.replay) replays++
            else host.send({ op: 'ack', id: event.id })
          }
        },
        (code) => {
          if (code) error = error || 'unexpected host exit'
        },
        env,
      )
      return profile
    }
    let detached = false
    // A wall clock correction must not consume the host's connection budget.
    const now = Date.now
    let offset = 0
    t.mock.method(Date, 'now', () => now() + (offset += 30000))
    const first = attach()
    const pid = host.pid
    t.after(async () => {
      if (!ended(pid) && detached) attach()
      await host.close()
      if (ended(pid)) fs.rmSync(dir, { recursive: true, force: true, maxRetries: 3 })
    })
    async function until(fn) {
      for (let i = 0; i < 350; i++) {
        if (error) throw Error(error)
        if (fn()) return
        await delay(35)
      }
      throw Error('Timeout ' + fn + ' last bytes ' + JSON.stringify(log.slice(-150)))
    }
    await until(() => layout && log.length)
    const sid = layout.spaces[0].root.content.active
    const shell = layout.pids[sid]
    const input = (data) => host.send({ op: 'input', data: data + '\r', id: sid })
    input(
      windows
        ? "$global:proof='Session'+'Preserved';Write-Output $proof"
        : "proof=Session'Preserved'; echo $proof",
    )
    await until(() => log.includes('SessionPreserved'))
    const gate = path.join(dir, 'go')
    input(
      windows
        ? "while(!(Test-Path go)){Start-Sleep -Milliseconds 50};[Console]::Write(('x'*600000));Write-Output ($proof+'Detached');New-Item done -ItemType File | Out-Null"
        : "while [ ! -f go ]; do sleep .05; done; printf '%0600000d' 0; echo ${proof}Detached; touch done",
    )
    await delay(150)
    host.detach()
    detached = true
    fs.writeFileSync(gate, '')
    await until(() => ended(pid) || fs.existsSync(path.join(dir, 'done')))
    assert.equal(ended(pid), false, 'Host exited on disconnect')
    layout = null
    log = ''
    const second = attach()
    detached = false
    assert(second.resume)
    assert.equal(second.control, first.control)
    assert.equal(host.pid, pid)
    await until(() => layout && log.includes('SessionPreservedDetached'))
    assert.equal(replays, 1)
    assert.equal(layout.pids[sid], shell)
    assert.equal(log.match(/SessionPreservedDetached/g).length, 1)
    input(windows ? "Write-Output ($proof+'Live')" : 'echo ${proof}Live')
    await until(() => log.includes('SessionPreservedLive'))
    assert.equal(log.match(/SessionPreservedLive/g).length, 1)
    await host.close()
    assert.ok(!fs.existsSync(path.join(dir, 'desktop-host.json')))
    function ended(pid) {
      try {
        process.kill(pid, 0)
        return false
      } catch (e) {
        return e.code === 'ESRCH'
      }
    }
    await until(() => ended(pid) && ended(shell))
  },
)
