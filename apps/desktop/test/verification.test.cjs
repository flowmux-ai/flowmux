// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const verify = require('../verification.cjs')
test('Checks capture failure, stop a running process and isolate a pixel change', async () => {
  const node = '"' + process.execPath + '"'
  const result = await verify.command('one', process.cwd(), node + ' -e "console.log(42); process.exit(2)"')
  assert.equal(result.exit_code, 2)
  assert.match(result.output, /42/)
  const running = verify.command('one', process.cwd(), node + ' -e "setTimeout(()=>{},30000)"')
  await verify.stop('one')
  assert.equal((await running).stopped, true)
  const before = Buffer.alloc(8)
  const after = Buffer.from(before)
  after[7]++
  assert.equal(verify.compare(before, after).count, 1)
})

test('A check survives reopen and cannot move to a different prompt', t => {
  const fs = require('node:fs')
  const dir = fs.mkdtempSync(require('node:path').join(require('node:os').tmpdir(), 'verify-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  const store = require('../transcript-store.cjs')
  store.append(dir, {}, 'a', [{ own: true, body: 'one' }, { body: 'answer' }])
  assert.equal(store.verify(dir, 'a', 0, 'two', {}), false)
  assert.equal(store.verify(dir, 'a', 0, 'one', { output: 'OK' }), true)
  assert.equal(store.transcript(dir, 'a')[0].verifications[0].output, 'OK')
})
