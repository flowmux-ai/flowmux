// SPDX-License-Identifier: GPL-3.0-or-later
// Run with node --expose-gc test/history-memory.cjs. Measures xterm data
// and a synchronous search only. Use memory.ps1 for the app process tree.
const assert = require('node:assert/strict')
const { Terminal } = require('@xterm/xterm')
const { compactRows } = require('../compact.cjs')
const { outputScanner } = require('../scrollback.cjs')

function retainedMiB() {
  global.gc()
  global.gc()
  const { heapUsed, arrayBuffers } = process.memoryUsage()
  return {
    arrayBuffersMiB: (arrayBuffers / 1048576).toFixed(2),
    heapAndBuffersMiB: ((heapUsed + arrayBuffers) / 1048576).toFixed(2),
  }
}

async function run() {
  const terms = []
  const text = Array.from({ length: 5100 }, (_, i) =>
    '\x1b[32mFlowmux\x1b[0m  ' + i + ' ' + (i % 3 ? 'abcde' : '한글🐈') +
    '0123456789'.repeat(6) + '\r\n',
  ).join('')
  try {
    for (let i = 0; i < 12; i++) {
      const term = new Terminal({ cols: 100, rows: 30, scrollback: 5000 })
      terms.push(term)
      await new Promise((done) => term.write(text, done))
      assert.ok(compactRows(term, 0, 5000) > 0)
    }
    console.log('Packed history', retainedMiB())
    for (let pass = 1; pass <= 5; pass++) {
      const match = outputScanner('flowmux  3817', false)
      let hits = 0
      const start = performance.now()
      for (const term of terms) {
        const buffer = term.buffer.normal
        for (let i = buffer.length - 1; i >= 0; i--) if (match(buffer, i)) hits++
      }
      const ms = performance.now() - start
      console.log({ pass, hits, ms: ms.toFixed(1), ...retainedMiB() })
      assert.equal(hits, terms.length)
    }
    for (const term of terms) assert.equal(compactRows(term, 0, 5000), 0)
  } finally {
    for (const term of terms) term.dispose()
  }
}

run().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
