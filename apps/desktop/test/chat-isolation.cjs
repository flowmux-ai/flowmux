// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { spawnSync } = require('node:child_process')

module.exports = async ({ js, state, count, wait, click }) => {
  const profile = process.env.FLOWMUX_DESKTOP_PROFILE
  const group = pid => fs.readFileSync('/proc/' + pid + '/cgroup', 'utf8').trim().slice(3)
  const read = (scope, key) => fs.readFileSync(path.join('/sys/fs/cgroup', scope, key), 'utf8').trim()
  const pids = id => JSON.parse(fs.readFileSync(path.join(profile, id + '.pid')))
  const supports = (...properties) => spawnSync('systemd-run',
    ['--user', '--scope', '--quiet', '--collect', ...properties, '--', 'true'], { timeout: 2000 }).status === 0
  const options = options => js('window.flowmux.service(' + JSON.stringify({ op: 'options', options }) + ')')
  async function ask(prompt) {
    await js(`{
      const field = document.querySelector('.compose textarea')
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(field,${JSON.stringify(prompt)})
      field.dispatchEvent(new Event('input',{bubbles:true}))
    }`)
    await click('Send')
  }
  const pane = state().spaces[0].focus
  const replies = n => wait(`document.querySelector('.transcript')?.innerText.split("Later response").length === ${n + 1}`)
  async function open() {
    const before = await js('document.querySelectorAll(".tab").length')
    await js('window.flowmux.send(' + JSON.stringify({ op: 'surface', pane, kind: 'chat', value: 'codex' }) + ')')
    await count('.tab', before + 1)
    await count('.compose textarea', 1)
    await replies(0)
    await ask('Later message')
    await replies(1)
    return state().spaces[0].root.content.active
  }
  await count('.xterm-screen', 1)
  const [[terminal, shell]] = Object.entries(state().pids)
  await options({ pane_memory_high: '160M' })
  const sibling = await open()
  const first = pids(sibling)
  if (!fs.existsSync('/sys/fs/cgroup/cgroup.controllers') || !supports()) {
    assert.equal(fs.readFileSync('/proc/' + first.agent + '/oom_score_adj', 'utf8').trim(), '500')
    console.log('No user manager or cgroup v2. Checked chat OOM score only.')
    return
  }
  // Sustained throttling counts towards the entire user's systemd-oomd threshold.
  await options({ pane_memory_high: '', pane_memory_max: '128M' })
  const id = await open()
  const { host, agent } = pids(id)
  const scope = group(agent)
  assert.equal(host, first.host)
  assert.match(group(host), /\/flowmux-chat-host-\d+\.scope$/)
  assert.match(scope, /\/flowmux-chat-[\da-f-]+\.scope$/)
  assert.equal(new Set([process.pid, host, first.agent, agent, shell].map(group)).size, 5)
  for (const pid of [process.pid, host]) {
    const unit = path.basename(group(pid))
    if (pid === process.pid && unit !== 'app-com.flowmux.App-' + pid + '.scope') continue
    const pref = spawnSync('systemctl', ['--user', 'show', '-p', 'ManagedOOMPreference', '--value', unit],
      { encoding: 'utf8' }).stdout.trim()
    if (pref) assert.equal(pref, 'avoid')
  }
  assert.equal(read(group(host), 'memory.max'), 'max')
  assert.equal(read(group(first.agent), 'memory.high'), String(160 * 1024 ** 2))
  assert.equal(read(group(first.agent), 'memory.max'), 'max')
  assert.equal(read(scope, 'memory.high'), 'max')
  assert.equal(read(scope, 'memory.max'), String(128 * 1024 ** 2))
  assert.equal(read(scope, 'memory.swap.max'), '0')
  if (!supports('--property=OOMPolicy=kill')) {
    console.log('Verified separate chat scopes and limits. This manager lacks scope OOMPolicy.')
    return
  }
  assert.equal(read(scope, 'memory.oom.group'), '1')
  await ask('Exceed memory')
  await wait('document.body.innerText.includes("This chat ran out of memory")')
  assert.equal(fs.existsSync('/proc/' + agent), false)
  assert.equal(state().spaces[0].root.content.active, id)
  await js("window.flowmux.service({op:'options',resetGeneral:true})")
  await click('Connect')
  await wait("document.querySelector('.location [role=status]')?.innerText === 'Connected'")
  const resumed = pids(id)
  assert.equal(resumed.host, host)
  assert.notEqual(group(resumed.agent), scope)
  assert.equal(read(group(resumed.agent), 'memory.max'), 'max')
  await ask('Later message')
  await replies(2)
  await js(`document.querySelector('.tab[data-surface="${sibling}"] [role=tab]').click()`)
  await wait(`document.querySelector('.tab.is-active').dataset.surface === "${sibling}"`)
  await ask('Later message')
  await replies(2)
  assert.deepEqual(pids(sibling), first)
  process.kill(first.agent, 0)
  assert.equal(state().pids[terminal], shell)
  await js(`document.querySelector('.tab[data-surface="${terminal}"] [role=tab]').click()`)
  await js('window.flowmux.send(' + JSON.stringify({ op: 'input', id: terminal, data: "echo shell-''alive\r" }) + ')')
  await wait("document.querySelector('.xterm-rows')?.textContent.includes('shell-alive')")
  console.log('Chat child OOM isolated, reconnect, sibling replies and terminal output passed')
}
