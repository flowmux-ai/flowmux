// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { ipcMain } = require('electron')
const { setTimeout: delay } = require('node:timers/promises')

module.exports = async ({ win, js, wait, post, id, change }) => {
  const debuggerApi = win.webContents.debugger
  debuggerApi.attach()
  const point = () => js(`(()=>{
      const r=document.querySelector('.xterm-screen').getBoundingClientRect()
      return [Math.round(r.right-35), Math.round(r.y+64)]
    })()`)
  const notch = async () => {
    const [x, y] = await point()
    await debuggerApi.sendCommand('Input.dispatchMouseEvent', {
      type: 'mouseWheel',
      x,
      y,
      deltaX: 0,
      deltaY: -100,
    })
  }
  const speed = (value) => change('terminal_wheel_scroll_multiplier', value)
  const write = async (sequence) => {
    await js('delete document.documentElement.dataset.rows')
    post({ id, bytes: Buffer.from(sequence), fixture: 'last' })
    await wait('document.documentElement.dataset.rows !== undefined')
  }
  const wheel = (deltas, event = (deltaY) => ({ deltaMode: 1, deltaY })) =>
    js(`{
    const el=document.querySelector('.xterm-screen')
    const {x,y}=el.getBoundingClientRect()
    for(const event of ${JSON.stringify(deltas.map(event))}) el.dispatchEvent(new WheelEvent('wheel',{
      bubbles:true,cancelable:true,...event,clientX:x+40,clientY:y+40
    }))
  }`)
  const listeners = ipcMain.listeners('desktop:command')
  let input = '',
    top
  // Read the visible grid through the same path as read-screen. Keep test
  // application reports out of the shell, acknowledging each write.
  function record(e, m) {
    if (m.op === 'input' && m.id === id) {
      input += m.data
      post({ written: id })
    } else if (m.op === 'terminalResult' && m.request === 'wheel') {
      top = Number(m.text.split('\n')[0])
    } else for (const listener of listeners) listener(e, m)
  }
  async function firstRow() {
    top = undefined
    post({ terminal: { id, request: 'wheel' } })
    for (let i = 0; top === undefined && i < 100; i++) await delay(20)
    assert.ok(Number.isInteger(top), 'Expected a numbered row in the terminal')
    return top
  }
  for (const listener of listeners) ipcMain.off('desktop:command', listener)
  ipcMain.on('desktop:command', record)
  try {
    // Applications can set their own background with OSC 11.
    await write('\x1b]11;#123456\x07')
    await change('scrollback_lines', 1000000)
    await write('large history\r\n'.repeat(5600))
    assert.ok(await js('Number(document.documentElement.dataset.rows) > 5000'))
    await change('scrollback_lines', 1000)
    await write('\r')
    assert.equal(await js('document.documentElement.dataset.rows'), '1000')
    await write(Array.from({ length: 1400 }, (_, i) => i + '\r\n').join(''))
    assert.equal(await js('document.documentElement.dataset.rows'), '1000')
    const distances = []
    for (const value of [0.5, 1, 5]) {
      await speed(value)
      const before = await firstRow()
      await notch()
      await delay(250)
      distances.push(before - (await firstRow()))
    }
    assert.ok(
      distances[0] > 0 && distances[0] < distances[1] && distances[1] < distances[2],
      String(distances),
    )
    console.log('Normal scrollback distances at 0.5, 1, 5', distances)
    input = ''
    await write('\x1b]11;?\x07\x1b]111\x07')
    for (let i = 0; !input && i < 100; i++) await delay(20)
    assert.ok(input.includes('11;rgb:1212/3434/5656'), 'Background after scrolling changes ' + input)
    await write('\x1b[?1049h\x1b[?1l')
    for (let ticks = 2; ticks <= 20; ticks++) {
      await speed(ticks / 4)
      input = ''
      await wheel([-1, -1, -1, -1, 1, 1, 1, 1])
      const expected = '\x1b[A'.repeat(ticks) + '\x1b[B'.repeat(ticks)
      for (let i = 0; input.length < expected.length && i < 100; i++) await delay(20)
      assert.equal(input, expected, 'Wheel multiplier ' + ticks / 4)
    }
    await speed(0.5)
    input = ''
    await wheel([-1, 1, 1])
    await js("window.flowmux.service({op:'version'})")
    assert.equal(input, '\x1b[B')
    console.log('19 alternate screen speeds and direction change passed')
    await write('\x1b[?1000h\x1b[?1006h')
    await speed(3.25)
    // A CLI can receive several wheel ticks in one Chromium event or a tick in parts.
    // Dispatch in the page: the debugger only sends whole ticks, and events from
    // sendInputEvent can arrive seconds later while the test window is hidden.
    for (const ticks of [[1, 1, 1, 1], [-4], [0.25, 0.25, 0.5, 1, 2]]) {
      input = ''
      await wheel(ticks, (n) => ({ deltaY: n * -40, wheelDeltaY: n * 120 }))
      for (let i = 0; input.split('M').length < 14 && i < 150; i++) await delay(20)
      const report = input.match(/^\x1b\[<(64|65);\d+;\d+M/)
      assert.equal(report?.[1], ticks[0] > 0 ? '64' : '65')
      assert.equal(input, report[0].repeat(13), 'SGR wheel ticks ' + ticks)
    }
    console.log('CLI received 13 SGR reports at 3.25× for separate, coalesced and fractional ticks')
    await write('\x1b[?1006l\x1b[?1000l')
  } finally {
    ipcMain.off('desktop:command', record)
    for (const listener of listeners) ipcMain.on('desktop:command', listener)
    await write('\x1b[?1049l')
  }

  // Exercise the actual binary IPC and PTY path at a column above 95,
  // where UTF-8 re-encoding would corrupt a legacy mouse coordinate.
  if (process.platform !== 'win32') {
    await speed(1.25)
    const profile = process.env.FLOWMUX_DESKTOP_PROFILE
    const data = path.join(profile, 'wheel.bin')
    const command = 'stty raw -echo && head -c 30 >wheel.bin; stty sane\r'
    await js('window.flowmux.send(' + JSON.stringify({ op: 'input', id, data: command }) + ')')
    for (let i = 0; !fs.existsSync(data) && i < 150; i++) await delay(40)
    assert.ok(fs.existsSync(data), 'Waiting for the raw PTY reader')
    await write('\x1b[?1000h')
    for (let i = 0; i < 4; i++) {
      await notch()
      await delay(70)
    }
    for (let i = 0; fs.statSync(data).size < 30 && i < 100; i++) await delay(30)
    await write('\x1b[?1000l')
    const bytes = fs.readFileSync(data)
    assert.equal(bytes.length, 30)
    assert.ok(bytes[4] > 127)
    assert.equal(
      bytes.toString('latin1'),
      ('\x1b[M`' + bytes.subarray(4, 6).toString('latin1')).repeat(5),
    )
    console.log('Raw PTY received five legacy reports, column', bytes[4] - 32)
  }
  debuggerApi.detach()
}
