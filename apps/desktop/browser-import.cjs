// SPDX-License-Identifier: GPL-3.0-or-later
const { execFile } = require('node:child_process')
const path = require('node:path')
const { randomUUID } = require('node:crypto')

function helperPath() {
  const host = require('./transport.cjs').binary()
  if (!host) return
  const file = path.join(
    path.dirname(host),
    'flowmux-desktop-cookies' + (process.platform === 'win32' ? '.exe' : ''),
  )
  if (require('node:fs').existsSync(file)) return file
}
function helper(request) {
  const file = helperPath()
  if (!file) return Promise.reject(Error('Build the desktop cookie helper first.'))
  return new Promise((resolve, reject) => {
    const child = execFile(
      file,
      [],
      { timeout: 120000, maxBuffer: 16 * 1024 * 1024, windowsHide: true },
      (error, stdout) => {
        // execFile errors contain stdout; never expose cookie values through errors.
        if (error)
          return reject(
            Error('Cookie helper failed. Check that it is installed beside the desktop host.'),
          )
        try {
          const result = JSON.parse(stdout)
          if (result.error) throw Error(result.error)
          resolve(result)
        } catch (e) {
          reject(e instanceof SyntaxError ? Error('Invalid cookie helper response') : e)
        }
      },
    )
    child.stdin.on('error', () => {})
    child.stdin.end(JSON.stringify(request))
  })
}
function site(url) {
  const parsed = new URL(url)
  if (!['http:', 'https:'].includes(parsed.protocol))
    throw Error('Open an HTTP or HTTPS site before importing cookies.')
  return parsed.hostname
}
function nativeCookie(cookie, host) {
  const domain = cookie.host?.replace(/^\./, '').toLowerCase()
  if (!domain || (host !== domain && !(cookie.host.startsWith('.') && host.endsWith('.' + domain))))
    throw Error('Cookie source returned a different site; nothing was imported.')
  if (
    typeof cookie.name !== 'string' ||
    !cookie.name ||
    /[\s;=\x00-\x1f\x7f]/.test(cookie.name) ||
    [cookie.value, cookie.path, cookie.host].some(
      (v) => typeof v !== 'string' || /[;\r\n\x00]/.test(v),
    ) ||
    !cookie.path.startsWith('/')
  )
    throw Error('Invalid cookie data; nothing was imported.')
  const sameSite = {
    lax: 'lax',
    strict: 'strict',
    none: 'no_restriction',
    no_restriction: 'no_restriction',
  }[cookie.same_site]
  if (!sameSite) throw Error('Invalid cookie SameSite policy')
  // Firefox stores a cookie without a policy as none. Chromium refuses none
  // unless the cookie is Secure.
  const unspecified = sameSite === 'no_restriction' && cookie.secure !== true
  const result = {
    url: `${cookie.secure ? 'https' : 'http'}://${domain}${cookie.path}`,
    name: cookie.name,
    value: cookie.value,
    path: cookie.path,
    secure: cookie.secure === true,
    httpOnly: cookie.http_only === true,
    sameSite: unspecified ? 'unspecified' : sameSite,
  }
  if (cookie.host.startsWith('.')) result.domain = cookie.host
  if (cookie.expires_at != null) {
    result.expirationDate = Date.parse(cookie.expires_at) / 1000
    if (!Number.isFinite(result.expirationDate)) throw Error('Invalid cookie expiry')
  }
  return result
}
module.exports = function cookieImport(tab, request = helper) {
  let pending
  return {
    cancel() {
      pending = null
    },
    async begin() {
      const wc = tab.view.webContents
      const context = { token: randomUUID(), host: site(wc.getURL()), generation: tab.generation }
      pending = context
      const found = await request({ action: 'discover' })
      if (pending !== context || tab.generation !== context.generation || wc.isDestroyed())
        throw Error('The page changed. Reopen Import cookies.')
      context.profiles = found.profiles
      return {
        token: context.token,
        persistent: wc.session.isPersistent(),
        host: context.host,
        accessDenied: found.accessDenied,
        profiles: found.profiles.map((p, index) => ({
          index,
          label: p.name.startsWith(p.browser + ' — ') ? p.name : p.browser + ' · ' + p.name,
        })),
      }
    },
    async apply(q) {
      const context = pending,
        wc = tab.view.webContents
      const valid = () =>
        pending === context &&
        !wc.isDestroyed() &&
        context.generation === tab.generation &&
        site(wc.getURL()) === context.host
      if (
        !context ||
        q.token !== context.token ||
        q.consent !== true ||
        context.busy ||
        !Number.isInteger(q.index) ||
        !context.profiles?.[q.index] ||
        !valid()
      )
        throw Error('Select a browser profile and explicitly approve this site before importing.')
      context.busy = true
      let count = 0,
        rejected = 0
      try {
        const imported = await request({
          action: 'read',
          host: context.host,
          profile: context.profiles[q.index],
        })
        if (!valid()) throw Error('The page changed. Nothing was imported.')
        const cookies = imported.cookies.map((c) => nativeCookie(c, context.host))
        for (const cookie of cookies) {
          if (!valid()) throw Error('The page changed during import.')
          // Native error strings can contain values. Report only how many failed,
          // and keep going: the session cookie may come after an invalid one.
          await wc.session.cookies.set(cookie).then(
            () => count++,
            () => rejected++,
          )
        }
        await wc.session.cookies.flushStore().catch(() => {
          throw Error('Could not flush the browser cookie store.')
        })
        return { count, skipped: imported.skipped + rejected }
      } catch (error) {
        throw Error(
          `${error.message} ${count} cookies were applied. Reopen Import cookies to retry.`,
        )
      } finally {
        if (pending === context) pending = null
      }
    },
  }
}
module.exports.nativeCookie = nativeCookie
module.exports.helper = helper
module.exports.available = () => !!helperPath()
