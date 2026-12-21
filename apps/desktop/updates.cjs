// SPDX-License-Identifier: GPL-3.0-or-later
// Mirrors update/check.rs and the ReleasePage gate in update/origin.rs.
// The installer independently checks Desktop asset names and signatures.
const api = 'https://api.github.com/repos/flowmux-ai/flowmux/releases/latest'
const tags = 'https://github.com/flowmux-ai/flowmux/releases/tag/'
const day = 24 * 60 * 60 * 1000

function version(tag) {
  if (typeof tag !== 'string' || !/^v?\d{1,20}\.\d{1,20}\.\d{1,20}$/.test(tag)) return null
  const parts = tag.replace(/^v/, '').split('.').map(BigInt)
  return parts.every((n) => n < 2n ** 64n) ? parts.join('.') : null
}

function newer(a, b) {
  const right = b.split('.')
  for (const [i, n] of a.split('.').entries()) {
    const diff = BigInt(n) - BigInt(right[i])
    if (diff) return diff > 0n
  }
  return false
}

async function latest(fetch) {
  const response = await fetch(api, {
    credentials: 'omit',
    redirect: 'error',
    cache: 'no-store',
    signal: AbortSignal.timeout(10000),
  })
  if (!response.ok) throw Error('GitHub release check failed (' + response.status + ')')
  const data = await response.json()
  const target = version(data?.tag_name)
  if (!target || data.draft || data.prerelease) throw Error('Invalid stable release tag')
  return { target, tag: data.tag_name, assets: data.assets }
}

function updates({ running, fetch, open, settings, notify, installer, sourceRoot, confirmBuild }) {
  let building = false, progress = ''
  async function rebuild() {
    if (!sourceRoot || !require('node:path').isAbsolute(sourceRoot) || building || stopped)
      throw Error('Source build unavailable')
    building = true
    progress = ''
    publish()
    try {
      if (!await confirmBuild(sourceRoot) || stopped) return
      const script = require('node:path').join(sourceRoot, 'install.sh')
      if (!(await require('node:fs/promises').lstat(script)).isFile())
        throw Error('Expected the original install.sh in the source checkout.')
      const child = require('node:child_process').spawn('/bin/bash', ['./install.sh'], {
        cwd: sourceRoot, stdio: ['ignore', 'pipe', 'pipe'],
      })
      for (const stream of [child.stdout, child.stderr]) stream.setEncoding('utf8').on('data', data => {
        const stage = data.split('\n').findLast(line => line.startsWith('==> '))
        if (stage && !stopped) {
          progress = stage.slice(4, 240)
          publish()
        }
      })
      const [code] = await require('node:events').once(child, 'close')
      if (code !== 0) throw Error('Build failed. Run ./install.sh in the checkout for details or prerequisite prompts.')
      progress = 'Installed. Fully restart Flowmux to use this build.'
    } catch (e) {
      progress = e.message
      throw e
    } finally {
      building = false
      if (!stopped) publish()
    }
  }
  const current = version(running)
  let ignored = version(settings.ignoredRelease())
  let release,
    stale = false,
    pending,
    timer,
    stopped = false
  function publish() {
    const available = release && newer(release.target, current) ? release.target : null
    notify({
      running,
      ...(sourceRoot && { sourceRoot, building, progress }),
      checked: !!release,
      canInstall: !!(!stale && available && installer?.available(release)),
      canRollback: !!installer,
      checking: !!pending,
      available,
      show: !!available && (!ignored || newer(available, ignored)),
    })
  }
  function check() {
    if (!current || !fetch || stopped) return Promise.reject(Error('Release check unavailable'))
    if (!pending) {
      pending = latest(fetch)
        .then((result) => {
          release = result
          stale = false
        })
        .catch((error) => {
          // Keep the last release page, but require a fresh manifest for installation.
          stale = true
          throw error
        })
        .finally(() => {
          pending = null
          if (!stopped) publish()
        })
      publish()
    }
    return pending
  }
  function background() {
    check().catch(() => {})
  }
  return {
    start() {
      if (timer || stopped) return
      if (!current || !fetch) return publish()
      timer = setInterval(background, day)
      timer.unref()
      background()
    },
    stop() {
      stopped = true
      clearInterval(timer)
    },
    check,
    act(action, target) {
      if (action === 'rebuild') return rebuild()
      if (!pending && !stopped && installer && action === 'rollback') return installer.run()
      if (pending || stopped || !release || target !== release.target || !newer(target, current))
        throw Error('Release changed. Check for updates again.')
      if (action === 'install' && installer) {
        if (stale) throw Error('Check for updates again before installing.')
        return installer.run(release)
      }
      if (action === 'open') return open(tags + release.tag)
      if (action !== 'ignore') throw Error('Unknown update action')
      if (!ignored || newer(target, ignored)) {
        settings.ignoredRelease(target)
        ignored = target
        publish()
      }
    },
  }
}
module.exports = { updates, version, newer }
