// SPDX-License-Identifier: GPL-3.0-or-later
// Hidden benchmark. Real PTYs, synthetic VT records to avoid mutating shell history.
const fs = require('node:fs')
const path = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async (win, paths, post) => {
  const js = (s) => win.webContents.executeJavaScript(s)
  const dir = process.env.FLOWMUX_DESKTOP_PROFILE
  async function wait(check) {
    for (let i = 0; i < 500; i++) {
      if (await check()) return
      await delay(50)
    }
    throw Error('Timeout: ' + check)
  }
  async function sample(name) {
    await delay(2600)
    const stage = path.join(dir, name)
    fs.writeFileSync(stage + '.tmp', JSON.stringify({ pid: process.pid, tabs: paths.size }))
    fs.renameSync(stage + '.tmp', stage + '.stage')
    await wait(() => fs.existsSync(stage + '.ok'))
  }
  const split = process.env.FLOWMUX_BENCH_LAYOUT === 'grid'
  for (let n = 1; n <= 12; n++) {
    const previous = new Set(paths.keys())
    const action = split && n <= 4 ? (n === 2 ? 'Split right' : 'Split down') : 'Add tab'
    const pane = split && n >= 4 ? (n === 4 ? 2 : 3) : 0
    if (n !== 1)
      await js(`document.querySelectorAll('button[aria-label="${action}"]')[${pane}].click()`)
    await wait(
      async () =>
        paths.size === n &&
        (await js(
          "document.querySelectorAll('.tab').length===" +
            n +
            "&&!!document.querySelector('.xterm')",
        )),
    )
    if (n === 1) await sample('idle')
    await delay(800)
    const id = Array.from(paths.keys()).find((id) => !previous.has(id))
    if (split)
      await wait(() => js('document.querySelectorAll(".xterm").length===' + Math.min(4, n)))
    await js('delete document.documentElement.dataset.rows')
    for (let block = 0; block < 52; block++) {
      let text = ''
      for (let i = 0; i < 100; i++)
        text +=
          '\x1b[32mFlowmux\x1b[0m  ' +
          (block * 100 + i) +
          '  ' +
          'abcdef0123456789'.repeat(4) +
          '\r\n'
      post({ id, bytes: Buffer.from(text), fixture: block === 51 ? 'last' : 'rows' })
      await delay(4)
    }
    await wait(() => js('document.documentElement.dataset.rows==="5000"'))
    if ([1, 4, 12].includes(n)) await sample('full' + n)
  }
  if (process.env.FLOWMUX_BENCH_LAYOUT === 'windows') {
    const { detach } = require('./windows.cjs')
    const rounds = process.env.FLOWMUX_BENCH_SOAK === '1' ? 30 : 10
    for (let i = 1; i <= rounds; i++) {
      const { id, other, restore } = await detach(win, paths)
      // ConPTY can repaint the viewport on resize. Verify fresh output on each move.
      const marker = 'WindowCycle-' + i
      await delay(300)
      post({ id, bytes: Buffer.from('\r\n' + marker + '\r\n'), fixture: 'rows' })
      await wait(() =>
        other(
          "document.querySelector('.xterm-rows')?.textContent.includes(" +
            JSON.stringify(marker) +
            ')',
        ),
      )
      if (i === 1 || i === 10) await sample('detached' + i)
      await restore()
      if (i === 1 || i % 10 === 0) await sample('restored' + i)
    }
    if (rounds > 10) {
      // Leave V8 and Chromium idle without forcing a collection. Measure
      // separately from the transients just after the last window closes.
      await delay(15000)
      await sample('settled')
    }
  }
}
