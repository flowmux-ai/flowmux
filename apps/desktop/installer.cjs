// SPDX-License-Identifier: GPL-3.0-or-later
// Trust the public key shipped in this build. Neither release metadata nor a
// user-selected file can supply a different key, application or target OS.
const fs = require('node:fs')
const fsp = require('node:fs/promises')
const path = require('node:path')
const crypto = require('node:crypto')
const { pipeline } = require('node:stream/promises')
const { Readable, Transform } = require('node:stream')
const { version, newer } = require('./updates.cjs')
const max = 512 * 1024 * 1024
const pattern = /^(?:flowmux-desktop_(\d+\.\d+\.\d+)_(?:amd64\.exe|(?:amd64|arm64)\.deb)|flowmux-(\d+\.\d+\.\d+)-aarch64-apple-darwin\.dmg)$/
function packageVersion(name) {
  const match = pattern.exec(name)
  return match?.[1] || match?.[2]
}
function filename(target, platform = process.platform, machine = process.arch) {
  const arch = { x64: 'amd64', arm64: 'arm64' }[machine]
  if (arch && version(target) === target) {
    if (platform === 'linux') return 'flowmux-desktop_' + target + '_' + arch + '.deb'
    if (platform === 'darwin' && machine === 'arm64')
      return 'flowmux-' + target + '-aarch64-apple-darwin.dmg'
    if (platform === 'win32' && machine === 'x64') return 'flowmux-desktop_' + target + '_amd64.exe'
  }
  throw Error('Unsupported update target')
}
async function payload(file) {
  const name = path.basename(file)
  const matched = packageVersion(name)
  if (!matched || version(matched) !== matched)
    throw Error('Invalid Flowmux Desktop installer name')
  const info = await fsp.lstat(file)
  if (!info.isFile() || !info.size || info.size > max) throw Error('Invalid installer size or type')
  const hash = crypto.createHash('sha256')
  for await (const bytes of fs.createReadStream(file)) hash.update(bytes)
  return Buffer.from(name + '\n' + hash.digest('hex') + '\n')
}
// `open` hands the package to the system installer. `install` applies it here instead
// and returns false to fall back to `open`.
function installer({ publicKey, running, fetch, directory, confirm, choose, open, install }) {
  const key = crypto.createPublicKey(publicKey)
  if (key.asymmetricKeyType !== 'ed25519') throw Error('Expected an Ed25519 update key')
  const current = version(running)
  async function download(tag, name, size, file, progress) {
    const url = 'https://github.com/flowmux-ai/flowmux/releases/download/' + tag + '/' + name
    // Limit the time without data, so a slow connection can still finish.
    const stalled = new AbortController()
    const idle = setTimeout(() => stalled.abort(Error('Installer download stalled')), 60000)
    let received = 0
    try {
      const response = await fetch(url, {
        credentials: 'omit',
        cache: 'no-store',
        signal: stalled.signal,
      })
      if (!response.ok || !response.body) throw Error('Installer download failed')
      await pipeline(
        Readable.fromWeb(response.body),
        new Transform({
          transform(bytes, encoding, done) {
            idle.refresh()
            received += bytes.length
            if (received > size) return done(Error('Installer download exceeds expected size'))
            progress?.(Math.floor((received * 100) / size))
            done(null, bytes)
          },
        }),
        fs.createWriteStream(file, { flags: 'wx', mode: 0o600 }),
      )
    } finally {
      clearTimeout(idle)
    }
    if (received !== size) throw Error('Incomplete installer download')
  }
  function assets({ tag, target, assets }) {
    if (
      !current ||
      !version(tag) ||
      version(tag) !== target ||
      !newer(target, current) ||
      !Array.isArray(assets)
    )
      return
    const name = filename(target)
    const size = assets.find((a) => a?.name === name)?.size
    if (
      !Number.isSafeInteger(size) ||
      size <= 0 ||
      size > max ||
      !assets.some((a) => a?.name === name + '.sig' && a.size === 64)
    )
      return
    return { name, size }
  }
  let busy = false
  return {
    packageName: (target) => {
      try {
        return filename(target)
      } catch {
        return null
      }
    },
    available: (release) => !!assets(release),
    inApp: !!install,
    async run(release, progress) {
      if (busy) throw Error('An installer is already in progress')
      busy = true
      let temp
      try {
        let target, name, source, size
        if (release) {
          const candidate = assets(release)
          if (!candidate) throw Error('No signed installer for this platform')
          ;({ name, size } = candidate)
          target = release.target
        } else {
          source = await choose()
          if (!source) return
          name = path.basename(source)
          target = packageVersion(name)
          if (!target || name !== filename(target) || !current || !newer(current, target))
            throw Error('Choose an older Flowmux Desktop package for this platform')
        }
        if (!(await confirm(target, !!source))) return
        await fsp.mkdir(directory, { recursive: true, mode: 0o700 })
        temp = await fsp.mkdtemp(path.join(directory, 'flowmux-install-'))
        const file = path.join(temp, name)
        if (source) {
          for (const suffix of ['', '.sig']) {
            const stat = await fsp.lstat(source + suffix)
            if (!stat.isFile() || (suffix ? stat.size !== 64 : stat.size > max))
              throw Error('Invalid rollback package or signature')
            await fsp.copyFile(source + suffix, file + suffix, fs.constants.COPYFILE_EXCL)
          }
        } else {
          await download(release.tag, name + '.sig', 64, file + '.sig')
          await download(release.tag, name, size, file, progress)
        }
        if (!crypto.verify(null, await payload(file), key, await fsp.readFile(file + '.sig')))
          throw Error('Flowmux Desktop installer signature verification failed')
        if (install && (await install(file, target)) !== false) return { installed: target }
        const error = await open(file)
        if (error) throw Error(error)
        // The native installer reads the package asynchronously. Keep it with
        // its signature for later rollback, even after the desktop exits.
        temp = null
        return file
      } finally {
        busy = false
        if (temp) await fsp.rm(temp, { recursive: true, force: true })
      }
    },
  }
}
module.exports = { filename, payload, packageVersion, max, installer }
