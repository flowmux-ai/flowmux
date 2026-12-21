// SPDX-License-Identifier: GPL-3.0-or-later
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { windowsShell } = require('../shell.cjs')

test('Windows packaging retries only locked staging paths and restores rename', async (t) => {
  const fs = require('node:fs/promises')
  const path = require('node:path')
  const packageWindows = require('../tools/package-windows.cjs')
  const temp = path.resolve('build temp')
  const src = path.join(temp, 'electron-packager', 'electron.exe')
  const dst = path.join(path.dirname(src), 'Flowmux.exe')
  const locked = Object.assign(Error('locked'), { code: 'EPERM', errno: -4048, syscall: 'rename' })
  const missing = Object.assign(Error('missing'), { code: 'ENOENT' })
  const rename = t.mock.method(fs, 'rename', async () => {})
  rename.mock.mockImplementationOnce(async () => { throw locked })
  await packageWindows(async ({ tmpdir }) => {
    assert.equal(tmpdir, temp)
    await fs.rename(src, dst)
  }, {}, temp)
  assert.equal(fs.rename, rename)
  assert.deepEqual(rename.mock.calls.map(c => c.arguments), [[src, dst], [src, dst]])
  rename.mock.mockImplementationOnce(async () => { throw locked })
  await assert.rejects(packageWindows(() => fs.rename(temp + '-other', dst), {}, temp), locked)
  rename.mock.mockImplementationOnce(async () => { throw missing })
  await assert.rejects(packageWindows(() => fs.rename(src, dst), {}, temp), missing)
  assert.equal(rename.mock.callCount(), 4)
  assert.equal(fs.rename, rename)
})

test('Build downloads recover from resets but do not retry permanent failures', async () => {
  const download = require('../tools/build-download.cjs')
  const { HTTPError } = require('@electron/get')
  let attempts = 0
  const result = await download('Electron', async () => {
    if (++attempts === 1) throw new TypeError('fetch failed', { cause: { code: 'ECONNRESET' } })
    return 'complete'
  })
  assert.equal(result, 'complete')
  assert.equal(attempts, 2)
  await assert.rejects(download('ConPTY', async () => {
    attempts++
    throw new HTTPError(new Response(null, { status: 403 }))
  }), /ConPTY download failed \(HTTP 403\)/)
  assert.equal(attempts, 3)
})

test(
  'Windows console staging reuses verified offline files and rejects a mismatched archive',
  {
    skip: process.platform !== 'win32',
  },
  async (t) => {
    const stage = require('../tools/build-conpty.cjs')
    const fs = require('node:fs/promises')
    const path = require('node:path')
    const folder = await fs.mkdtemp(path.join(require('node:os').tmpdir(), 'flowmux-conpty-'))
    t.after(() => fs.rm(folder, { recursive: true, force: true }))
    for (const name of ['OpenConsole.exe', 'conpty.dll']) {
      await fs.copyFile(path.resolve(__dirname, '../bin/conpty', name), path.join(folder, name))
    }
    const files = await stage(folder, process.arch, () => assert.fail('An offline build must reuse both images'))
    assert.deepEqual(files, ['conpty.dll', 'OpenConsole.exe', 'LICENSE.txt'])
    assert.match(
      await fs.readFile(path.join(folder, 'LICENSE.txt'), 'utf8'),
      /Microsoft Corporation/,
    )
    await fs.writeFile(path.join(folder, 'OpenConsole.exe'), 'invalid fixture')
    await assert.rejects(
      stage(folder, process.arch, () => Buffer.from('invalid archive')),
      /SHA-256/,
    )
    assert.equal(await fs.readFile(path.join(folder, 'OpenConsole.exe'), 'utf8'), 'invalid fixture')
  },
)

const root = 'C:\\work\\project'
const installed = 'C:\\Program Files\\PowerShell\\7'
const portable = 'D:\\Apps\\PowerShell'
const legacy = 'C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe'

test('Windows honors explicit shell selection before probing installations', () => {
  for (const selected of [legacy, 'C:\\Tools\\custom.exe'])
    assert.equal(
      windowsShell({ FLOWMUX_DESKTOP_SHELL: selected }, root, () => assert.fail()),
      selected,
    )
})

test('PowerShell 7 discovery prefers the standard installation and accepts a complete portable installation', () => {
  const env = { PATH: '"' + portable + '\\";D:\\bin' }
  assert.equal(
    windowsShell(env, root, () => true),
    installed + '\\pwsh.exe',
  )
  assert.equal(
    windowsShell(env, root, (file) => file.startsWith(portable + '\\')),
    portable + '\\pwsh.exe',
  )
  assert.equal(
    windowsShell(env, root, (file) => file.endsWith('.exe')),
    legacy,
  )
  assert.equal(
    windowsShell({ ProgramW6432: 'E:\\Programs' }, root, () => true),
    'E:\\Programs\\PowerShell\\7\\pwsh.exe',
  )
})

test('PowerShell discovery ignores workspace, relative entries, network shares, preview and shims', () => {
  const Path =
    ';.;powershell;D:powershell;\\\\server\\powershell;C:\\Work\\PowerShell\\;C:\\work\\powershell\\bin\\pwsh;D:\\PowerShell\\7-preview;C:\\bin'
  assert.equal(
    windowsShell({ Path }, 'C:\\work\\powershell', (file) => {
      assert(file.startsWith(installed + '\\'), file)
      return false
    }),
    legacy,
  )
})
