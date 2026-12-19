// SPDX-License-Identifier: GPL-3.0-or-later
// Run separately so maxRSS includes only this isolated Node worker and fixture.
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const assert = require('node:assert/strict')
const { createHash } = require('node:crypto')
const { createReadStream } = require('node:fs')
const { project } = require('../project.cjs')

async function check() {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-file-bench-')))
  const file = path.join(root, 'sample.bin')
  const dest = path.join(root, 'sample copy.bin')
  const mib = 1024 * 1024
  const copy = (job) =>
    project(root, {
      id: 'fixture',
      op: 'fileOperation',
      action: 'copy',
      paths: [file],
      path: file,
      job,
    })
  try {
    const output = await fs.open(file, 'wx')
    const hash = createHash('sha256')
    const block = Buffer.alloc(mib)
    try {
      for (let i = 0; i < 256; i++) {
        block.fill(i)
        hash.update(block)
        await output.writeFile(block)
      }
    } finally {
      await output.close()
    }
    const peak = () => process.resourceUsage().maxRSS / 1024
    const before = peak()
    const start = performance.now()
    const result = await copy('complete')
    const elapsed = Math.round(performance.now() - start)
    const after = peak()
    assert.equal(result.error, '')
    assert.equal((await fs.stat(dest)).size, 256 * mib)
    console.log({
      platform: process.platform,
      node: process.version,
      elapsed,
      before,
      after,
      deltaMiB: after - before,
    })
    const digest = createHash('sha256')
    for await (const data of createReadStream(dest)) digest.update(data)
    assert.equal(digest.digest('hex'), hash.digest('hex'))
    const partial = path.join(root, 'sample copy 2.bin')
    const active = copy('abort')
    for (;;) {
      const info = await fs.stat(partial).catch(() => null)
      if (info && info.size > 0) {
        console.log('Cancel at', info.size, 'bytes')
        await project(root, { id: 'fixture', op: 'cancelFiles', job: 'abort' })
        break
      }
      const complete = await Promise.race([
        active,
        new Promise((resolve) => setTimeout(resolve, 1)),
      ])
      assert.equal(complete, undefined)
    }
    assert.equal((await active).error, 'Operation cancelled')
    await assert.rejects(fs.stat(partial), { code: 'ENOENT' })
    assert.equal((await fs.stat(file)).size, 256 * mib)
    assert.equal((await fs.stat(dest)).size, 256 * mib)
    console.log('SHA-256 matched, interrupted copy removed, source and prior copy preserved')
  } finally {
    await fs.rm(root, { recursive: true, force: true, maxRetries: 4 })
  }
}
check().catch((e) => {
  console.error(e)
  process.exitCode = 1
})
