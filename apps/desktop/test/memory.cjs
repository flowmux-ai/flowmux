// SPDX-License-Identifier: GPL-3.0-or-later
// Isolated benchmark. Real PTYs, synthetic VT records to avoid mutating shell history.
const measure = require('./measure.cjs')
const { setTimeout: delay } = require('node:timers/promises')
module.exports = async (win, paths, post, state, connection) => {
  const js = (s) => win.webContents.executeJavaScript(s)
  async function wait(check) {
    for (let i = 0; i < 500; i++) {
      if (await check()) return
      await delay(50)
    }
    throw Error('Timeout: ' + check)
  }
  const sample = (name, shells = paths.size) => measure(name, shells, 2600, state)
  if (process.env.FLOWMUX_BENCH_LAYOUT === 'scale')
    return require('./scale.cjs')({ win, js, wait, sample, state })
  const split = process.env.FLOWMUX_BENCH_LAYOUT === 'grid'
  const multi = process.env.FLOWMUX_BENCH_LAYOUT === 'multi'
  const tabs = multi ? 13 : 12
  const background = process.env.FLOWMUX_BENCH_LAYOUT === 'background'
  async function fill(id) {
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
  }
  for (let n = 1; n <= tabs; n++) {
    // The first shell starts while the UI loads, so its tab can already be listed.
    const previous = new Set(n === 1 ? [] : paths.keys())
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
    if (process.env.FLOWMUX_BENCH_LAYOUT === 'single' && process.env.FLOWMUX_BENCH_CODEX)
      return require('./codex-gpu.cjs')(win, paths.keys().next().value, state, wait)
    await delay(800)
    const id = Array.from(paths.keys()).find((id) => !previous.has(id))
    if (split)
      await wait(() => js('document.querySelectorAll(".xterm").length===' + Math.min(4, n)))
    if (process.env.FLOWMUX_BENCH_LAYOUT === 'single') {
      const visible = process.env.FLOWMUX_TEST_VISIBLE === '1'
      const minutes = Number(process.env.FLOWMUX_BENCH_MINUTES)
      const start = Date.now()
      const check = async () => {
        if (visible && !win.isVisible()) throw Error('Expected a visible window')
        console.log('Single tab', {
          focused: win.isFocused(),
          visibility: await js('document.visibilityState'),
          webgl: await js("!!document.querySelector('.xterm-screen > canvas:not(.xterm-link-layer)')"),
        })
      }
      await check()
      await fill(id)
      await sample('loaded')
      const cursor = (show) =>
        post({ id, bytes: Buffer.from(show ? '\x1b[?25h' : '\x1b[?25l'), fixture: 'rows' })
      cursor(false)
      await sample('hiddenCursor')
      cursor(true)
      // Update one row repeatedly, like a CLI progress indicator.
      const timer = setInterval(() => {
        post({ id, bytes: Buffer.from('\r\x1b[32mFlowmux\x1b[0m  ' + Date.now()), fixture: 'rows' })
      }, 32)
      try {
        await sample('progress')
      } finally {
        clearInterval(timer)
      }
      for (let minute = 1; minute <= minutes; minute++) {
        await delay(Math.max(0, start + minute * 60000 - Date.now()))
        await fill(id)
        await check()
        await sample('minute' + minute)
      }
      await delay(4500)
      await check()
      await sample('settled')
      await searchAll(1)
      console.log('Retained output found in the single terminal')
      return
    }
    if (!background) await fill(id)
    else if (n === 12) for (const tab of paths.keys()) await fill(tab)
    if ([1, 4, 12].includes(n)) await sample((background && n < 12 ? 'empty' : 'full') + n)
  }
  async function searchAll(expected = 12) {
    await js(`document.querySelector('button[aria-label="Search all terminals"]').click()`)
    await wait(() => js("!!document.querySelector('dialog.output input')"))
    await js(`{
      const field = document.querySelector('dialog.output input')
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, 'Flowmux  3817')
      field.dispatchEvent(new Event('input', { bubbles: true }))
    }`)
    await wait(() => js("document.querySelectorAll('.output-list button').length === " + expected))
  }
  if (background) {
    await searchAll()
    await sample('searched')
  }
  if (multi) {
    const assert = require('node:assert/strict')
    const { detach } = require('./windows.cjs')
    const shells = { ...state().pids }
    const { id, child, other, restore } = await detach(win, paths)
    const visible = process.env.FLOWMUX_TEST_VISIBLE === '1'
    if (visible) {
      await wait(() => win.isVisible() && child().isVisible())
      const { workArea } = require('electron').screen.getDisplayMatching(win.getBounds())
      const width = Math.floor(workArea.width / 2)
      if (width >= 1050) {
        win.setBounds({ ...workArea, width })
        child().setBounds({ ...workArea, width, x: workArea.x + width })
      }
    }
    await delay(1200)
    // Keep parser progress separate from paint. A transferred DOM renderer
    // can be covered or scrolled away even when the live grid has updated.
    const cli = process.env.FLOWMUX_TEST_CLI
    const pane = await other("document.querySelector('.tab.is-active').closest('[data-pane]').dataset.pane")
    const exec = require('node:util').promisify(require('node:child_process').execFile)
    const readGrid = async () => {
      const { stdout } = await exec(cli, ['--json', 'read-screen', pane], {
        env: {
          ...process.env,
          FLOWMUX_SOCKET_PATH: connection.control.replace('pipe\\flowmux-', 'pipe\\flowmux-origin-'),
          FLOWMUX_CLI_TOKEN: connection.token,
        },
        windowsHide: true,
        timeout: 10000,
      })
      return JSON.parse(stdout).screen_contents.text
    }
    const start = Date.now()
    for (let minute = 0; minute <= Number(process.env.FLOWMUX_BENCH_MINUTES); minute++) {
      await delay(Math.max(0, start + minute * 60000 - Date.now()))
      assert.equal(await js("document.querySelectorAll('.tab').length"), tabs - 1)
      assert.equal(await other("document.querySelectorAll('.tab').length"), 1)
      if (visible) assert.ok(win.isVisible() && child().isVisible())
      await js("document.querySelectorAll('.tab')[" + (minute % (tabs - 1)) + '].click()')
      for (const tab of paths.keys()) await fill(tab)
      const marker = 'WindowMinute-' + minute
      post({ id, bytes: Buffer.from('\r\n' + marker + '\r\n'), fixture: 'rows' })
      if (cli && process.platform === 'win32') {
        assert.ok((await readGrid()).includes(marker), 'Live terminal grid missing ' + marker)
        console.log('Live grid verified', marker)
      }
      try {
        await wait(() =>
          other("document.querySelector('.xterm-rows')?.textContent.includes(" + JSON.stringify(marker) + ')'),
        )
      } catch (error) {
        console.error('Detached window', marker, await other(`({
          visibility: document.visibilityState,
          rows: document.querySelector('.xterm-rows')?.childElementCount,
          scrollTop: document.querySelector('.xterm-viewport')?.scrollTop,
          focused: document.hasFocus()
        })`))
        throw error
      }
      assert.deepEqual({ ...state().pids }, shells)
      await sample('minute' + minute)
    }
    await restore()
    await delay(15000)
    await sample('settled')
    await searchAll(tabs)
    console.log('Retained output found in all 13 terminals after multi-window soak')
  }
  if (process.env.FLOWMUX_BENCH_LAYOUT === 'windows') {
    const { detach } = require('./windows.cjs')
    const long = process.env.FLOWMUX_BENCH_ENDURANCE === '1'
    // Count distinct real xterm canvases in the main window without
    // retaining any of them. A move can expose another previously idle tab.
    const probe = await js(`(()=>{
      const seen = new WeakSet()
      let allocations = 0
      const inspect = () => {
        for (const canvas of document.querySelectorAll('.xterm-screen > canvas:not(.xterm-link-layer)')) {
          if (!seen.has(canvas)) {
            seen.add(canvas)
            allocations++
          }
        }
        return allocations
      }
      window.countTerminalCanvases = inspect
      return inspect()
    })()`)
    const rounds = long ? 100 : process.env.FLOWMUX_BENCH_SOAK === '1' ? 30 : 10
    const started = Date.now()
    const pids = Object.values(state().pids).sort()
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
      await js('window.countTerminalCanvases()')
      await restore()
      if (i === 1 || i % 10 === 0) await sample('restored' + i)
      const canvases = await js('window.countTerminalCanvases()')
      if (i % 10 === 0) console.log('Terminal canvases', { moves: i, initial: probe, added: canvases - probe })
      if (long && i % 10 === 0) {
        // Ten bursts over at least 30 minutes. Separate idle retention
        // from window creation and verify that no PTY was replaced.
        await delay(Math.max(0, started + i * 18000 - Date.now()))
        await sample('quiet' + i)
        require('node:assert/strict').deepEqual(Object.values(state().pids).sort(), pids)
      }
    }
    await js('delete window.countTerminalCanvases')
    if (rounds > 10) {
      // Leave V8 and Chromium idle without forcing a collection. Measure
      // separately from the transients just after the last window closes.
      await delay(15000)
      await sample('settled')
      // Inspect only after the last natural RSS sample. Never force GC
      // during the timed workload or ship a debugger in the actual app.
      if (long) {
        const debug = win.webContents.debugger
        debug.attach('1.3')
        try {
          await debug.sendCommand('HeapProfiler.collectGarbage')
          const counts = await debug.sendCommand('Memory.getDOMCounters')
          const heap = await debug.sendCommand('Runtime.getHeapUsage')
          console.log('After collection', JSON.stringify({ ...counts, ...heap }))
          require('node:assert/strict').ok(counts.documents <= 3, 'Detached windows retained')
        } finally {
          debug.detach()
        }
      }
      await searchAll()
      await js("document.querySelector('.output-list button').click()")
      await wait(() => js("!document.querySelector('dialog.output')"))
      console.log('Retained output found in all 12 terminals after ' + rounds + ' moves')
    }
  }
}
