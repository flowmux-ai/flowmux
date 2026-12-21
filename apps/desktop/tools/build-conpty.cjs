// SPDX-License-Identifier: GPL-3.0-or-later
// Stage the two native images together. No module installation or shell-time
// downloads. The Rust host checks these same hashes before it loads the DLL.
const { createHash } = require('node:crypto')
const { execFileSync } = require('node:child_process')
const fs = require('node:fs')
const path = require('node:path')
const { HTTPError } = require('@electron/get')
const retryDownload = require('./build-download.cjs')
const spec = require('../../../crates/flowmux-desktop-host/conpty.json')
const id = 'microsoft.windows.console.conpty'
const url =
  'https://api.nuget.org/v3-flatcontainer/' +
  id +
  '/' +
  spec.version +
  '/' +
  id +
  '.' +
  spec.version +
  '.nupkg'
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex')

async function download() {
  if (process.env.FLOWMUX_CONPTY_NUPKG) return fs.readFileSync(process.env.FLOWMUX_CONPTY_NUPKG)
  return retryDownload('ConPTY ' + spec.version + ' from api.nuget.org', async () => {
    const response = await fetch(url, { signal: AbortSignal.timeout(60000) })
    if (!response.ok) throw new HTTPError(response)
    return Buffer.from(await response.arrayBuffer())
  })
}

async function stage(
  dir = path.join(__dirname, '../bin/conpty'),
  arch = process.arch,
  get = download,
) {
  const cpu = { ia32: 'x86', x64: 'x64', arm64: 'arm64' }[arch]
  if (!cpu) throw Error('Unsupported Windows CPU ' + arch)
  const entries = [
    ['conpty.dll', 'runtimes/win-' + cpu + '/native/conpty.dll'],
    ['OpenConsole.exe', 'build/native/runtimes/' + cpu + '/OpenConsole.exe'],
  ]
  const missing = entries.filter(([name]) => {
    const file = path.join(dir, name)
    return !fs.existsSync(file) || hash(fs.readFileSync(file)) !== spec[arch][name]
  })
  if (missing.length) {
    const archive = await get()
    if (hash(archive) !== spec.sha256) throw Error('ConPTY package SHA-256 mismatch')
    const tar = path.join(process.env.SystemRoot, 'System32', 'tar.exe')
    const files = missing.map(([name, entry]) => {
      const bytes = execFileSync(tar, ['-xOf', '-', entry], {
        input: archive,
        maxBuffer: 4 * 1024 * 1024,
        windowsHide: true,
      })
      if (hash(bytes) !== spec[arch][name]) throw Error('Invalid ConPTY image ' + name)
      return [name, bytes]
    })
    fs.mkdirSync(dir, { recursive: true })
    for (const [name, bytes] of files) fs.writeFileSync(path.join(dir, name), bytes)
  }
  fs.copyFileSync(path.join(__dirname, '../licenses/ConPTY.txt'), path.join(dir, 'LICENSE.txt'))
  return [...entries.map(([name]) => name), 'LICENSE.txt']
}
module.exports = stage
