// SPDX-License-Identifier: GPL-3.0-or-later
// Plan limits, as in GTK's usage popover. Tokens stay in this process; only
// windows and error text reach the renderer.
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { spawn, execFile } = require('node:child_process')
const { executable } = require('./team-check.cjs')
const homeOf = (env) => env.HOME || os.homedir()
const claudeRoot = (env) => env.CLAUDE_CONFIG_DIR || path.join(homeOf(env), '.claude')
// Desktop launchers often omit the interactive shell's Node installation.
async function usageExecutable(env, name) {
  const bin = await executable(env, name)
  if (bin || process.platform === 'win32') return bin
  const home = homeOf(env)
  const dirs = [path.join(home, '.local/bin')]
  if (name === 'codex') {
    for (const [root, suffix] of [
      ['.nvm/versions/node', 'bin'],
      ['.local/share/fnm/node-versions', 'installation/bin'],
    ]) {
      const base = path.join(home, root)
      const versions = (await fs.readdir(base).catch(() => []))
        .filter((v) => /^v\d+\.\d+\.\d+$/.test(v))
        .sort((a, b) => b.localeCompare(a, 'en', { numeric: true }))
      for (const version of versions) {
        const PATH = path.join(base, version, suffix)
        const cli = await executable({ PATH }, name)
        if (cli && (await executable({ PATH }, 'node'))) return cli
      }
    }
    const shims = ['.volta/bin', '.asdf/shims', '.local/share/mise/shims', '.local/share/pnpm', '.bun/bin']
    dirs.push(...shims.map((dir) => path.join(home, dir)))
  }
  if (home === os.homedir()) dirs.push('/opt/homebrew/bin', '/usr/local/bin')
  return executable({ PATH: dirs.join(path.delimiter) }, name)
}
const commandPath = (env, bin) =>
  [path.dirname(bin), env.PATH || env.Path].filter(Boolean).join(path.delimiter)
const FABLE = 'top:seven_day_fable'
const number = (v) => {
  const n = typeof v === 'string' && v.trim() ? Number(v) : v
  return typeof n === 'number' && Number.isFinite(n) ? n : undefined
}
function resetAt(v) {
  const epoch = typeof v === 'number' ? v : /^\d+$/.test(v) ? Number(v) : undefined
  if (epoch !== undefined) return epoch >= 1e10 ? epoch : epoch * 1000
  const t = typeof v === 'string' ? Date.parse(v) : NaN
  return Number.isNaN(t) ? undefined : t
}
function durationLabel(m) {
  if (m === undefined) return 'Usage limit'
  const fixed = { 10080: 'Weekly', 1440: '1 day', 60: '1 hour', 1: '1 minute', 0: '0 minutes' }[m]
  if (fixed) return fixed
  if (m % 1440 === 0) return m / 1440 + ' days'
  if (m % 60 === 0) return m / 60 + ' hours'
  return m + ' minutes'
}
const label = (raw) => raw.replaceAll('_', ' ').replace(/^./, (c) => c.toUpperCase())
const windowOf = (id, used, minutes, scope, resets) => ({
  id,
  label: durationLabel(minutes),
  scope,
  used,
  resets,
})
function named(value, minutes, scope, id) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return
  const used = ['utilization', 'percent', 'used_percentage']
    .map((k) => number(value[k]))
    .find((n) => n !== undefined)
  if (used !== undefined) return windowOf(id, used, minutes, scope, resetAt(value.resets_at))
}
const kindMinutes = (kind) =>
  ({ five_hour: 300, session: 300, daily: 1440, weekly: 10080, seven_day: 10080 })[kind] ??
  (kind === 'weekly_all' || kind === 'weekly_scoped' ? 10080 : undefined)
const scopeName = (x) =>
  ['display_name', 'id'].map((k) => x?.[k]).find((s) => typeof s === 'string' && s.trim())
function fable(limit) {
  if (!['weekly_scoped', 'weekly', 'seven_day'].includes(limit.kind) || limit.scope?.surface)
    return false
  const model = limit.scope?.model
  if (model)
    return ['display_name', 'id'].some((k) =>
      /^(claude-)?fable$/i.test(String(model[k] ?? '').trim()),
    )
  return typeof limit.group === 'string' && /^fable$/i.test(limit.group)
}
function claudeWindows(body) {
  if (!body || typeof body !== 'object' || Array.isArray(body))
    throw Error('The Claude usage response was invalid.')
  const out = [
    named(body.five_hour, 300, undefined, 'top:five_hour'),
    named(body.seven_day, 10080, undefined, 'top:seven_day'),
  ]
  const extra = named(body.extra_usage, undefined, undefined, 'top:extra_usage')
  for (const [key, entry] of Object.entries(body)) {
    if (['five_hour', 'seven_day', 'limits'].includes(key) || (key === 'spend' && extra)) continue
    const m = /^(five_hour|seven_day)_(.+)$/.exec(key)
    const id = /^fable_(weekly|seven_day)$/.test(key) ? FABLE : 'top:' + key
    const scope = id === FABLE ? 'Fable' : label(m ? m[2] : key)
    out.push(
      named(
        entry,
        m ? (m[1] === 'five_hour' ? 300 : 10080) : id === FABLE ? 10080 : undefined,
        scope,
        id,
      ),
    )
  }
  for (const limit of Array.isArray(body.limits) ? body.limits : []) {
    if (!limit || typeof limit !== 'object') continue
    const key = JSON.stringify([
      limit.id ?? null,
      limit.kind ?? null,
      limit.group ?? null,
      limit.scope ?? null,
    ])
    const id =
      {
        '[null,"session","session",null]': 'top:five_hour',
        '[null,"weekly_all","weekly",null]': 'top:seven_day',
      }[key] || (fable(limit) ? FABLE : 'limits:' + key)
    const scoped = [scopeName(limit.scope?.model), scopeName(limit.scope?.surface)].filter(Boolean)
    const scope =
      id === FABLE
        ? 'Fable'
        : scoped.length
          ? scoped.join(' · ')
          : typeof limit.group === 'string' && !['session', 'weekly', 'daily'].includes(limit.group)
            ? label(limit.group)
            : undefined
    const w = named(limit, kindMinutes(limit.kind), scope, id)
    if (!w) continue
    // The array entry carries the precise Fable metadata.
    if (id === FABLE) out.splice(0, out.length, ...out.filter((x) => x?.id !== FABLE))
    out.push(w)
  }
  const seen = new Set()
  return out.filter((w) => w && !seen.has(w.id) && seen.add(w.id))
}
function codexWindows(reply) {
  if (reply.error) {
    const message = String(reply.error.message || '').toLowerCase()
    if (
      /not authenticated|authentication required|login required|not logged in|unauthorized/.test(
        message,
      )
    )
      throw Error('Check the local Codex login.')
    if (reply.error.code === -32601)
      throw Error(
        'The installed Codex CLI does not support usage reporting. Update Codex and retry.',
      )
    throw Error('The Codex usage request failed.')
  }
  const result = reply.result
  if (!result || typeof result !== 'object') throw Error('The Codex usage response was invalid.')
  const out = []
  const add = (snap, fallback, source) => {
    if (!snap || typeof snap !== 'object') return
    const scope = typeof snap.limitName === 'string' ? snap.limitName : fallback
    for (const key of ['primary', 'secondary']) {
      const w = snap[key]
      const used = number(w?.usedPercent)
      if (used === undefined) continue
      const m = number(w.windowDurationMins)
      const minutes = m >= 0 ? Math.round(m) : undefined
      const reset = number(w.resetsAt)
      out.push(windowOf(source + ':' + key, used, minutes, scope, reset && reset * 1000))
    }
    // Business plans report only the seat allowance.
    const left = number(snap.individualLimit?.remainingPercent)
    if (left !== undefined) {
      const reset = number(snap.individualLimit.resetsAt)
      out.push(
        windowOf(
          source + ':individualLimit',
          100 - left,
          undefined,
          scope || 'Individual',
          reset && reset * 1000,
        ),
      )
    }
  }
  const byId =
    result.rateLimitsByLimitId && typeof result.rateLimitsByLimitId === 'object'
      ? result.rateLimitsByLimitId
      : {}
  const rootId =
    result.rateLimits?.limitId ||
    Object.entries(byId).find(
      ([, s]) => JSON.stringify(s) === JSON.stringify(result.rateLimits),
    )?.[0]
  add(result.rateLimits, undefined, rootId || 'root')
  for (const [key, snap] of Object.entries(byId)) {
    const id = snap?.limitId || key
    if (id !== rootId) add(snap, snap?.limitName || id, id)
  }
  const seen = new Set()
  return out.filter((w) => !seen.has(w.id) && seen.add(w.id))
}
function keychain() {
  if (process.platform !== 'darwin') return Promise.resolve()
  // A locked keychain waits on a prompt; give up as GTK does.
  return new Promise((resolve) =>
    execFile(
      'security',
      ['find-generic-password', '-s', 'Claude Code-credentials', '-w'],
      { timeout: 5000, maxBuffer: 65536 },
      (error, stdout) => resolve(error ? undefined : stdout.trim()),
    ),
  )
}
// Match GTK's native CA trust and proxy support without changing other requests.
function claudeRequest(url, options, env) {
  const https = require('node:https')
  const { getCACertificates } = require('node:tls')
  const { json } = require('node:stream/consumers')
  const agent = new https.Agent({
    proxyEnv: env,
    ca: [...getCACertificates('default'), ...getCACertificates('system')],
  })
  return new Promise((resolve, reject) => {
    https
      .get(url, { ...options, agent }, (res) => {
        const status = res.statusCode
        const ok = status >= 200 && status < 300
        if (!ok) res.resume()
        resolve({ status, ok, json: () => json(res) })
      })
      .on('error', reject)
  })
}
async function claude(env, { request = claudeRequest, secret = keychain } = {}) {
  const root = claudeRoot(env)
  const raw = await fs.readFile(path.join(root, '.credentials.json'), 'utf8').catch(() => secret())
  if (!raw) throw Error('The local Claude login was not found.')
  let token
  try {
    token = JSON.parse(raw).claudeAiOauth?.accessToken
  } catch {
    throw Error('Could not read the Claude login information.')
  }
  if (typeof token !== 'string' || !token) throw Error('The local Claude login was not found.')
  let res
  try {
    res = await request(
      'https://api.anthropic.com/api/oauth/usage',
      {
        headers: {
          authorization: 'Bearer ' + token,
          'anthropic-beta': 'oauth-2025-04-20',
          accept: 'application/json',
        },
        signal: AbortSignal.timeout(10000),
      },
      env,
    )
  } catch (e) {
    throw Error(
      e.name === 'TimeoutError' || e.name === 'AbortError'
        ? 'The Claude usage request timed out.'
        : 'Could not connect to Claude usage. Check the proxy and corporate CA settings.',
    )
  }
  if (res.status === 401 || res.status === 403)
    throw Error('Run Claude once to refresh the local login.')
  if (!res.ok) throw Error('The Claude usage service returned HTTP ' + res.status + '.')
  return claudeWindows(await res.json().catch(() => null))
}
async function codex(env) {
  const bin = await usageExecutable(env, 'codex')
  if (!bin) throw Error('Codex CLI was not found.')
  const child = spawn(bin, ['app-server'], {
    env: { ...env, PATH: commandPath(env, bin) },
    stdio: ['pipe', 'pipe', 'ignore'],
    windowsHide: true,
    shell: process.platform === 'win32' && /\.(cmd|bat)$/i.test(bin),
  })
  const replies = {}
  let timer, missing
  try {
    missing = await new Promise((resolve, reject) => {
      let buffer = ''
      timer = setTimeout(() => resolve('The Codex usage request timed out.'), 10000)
      child.on('error', () => reject(Error('Could not start the Codex usage collector.')))
      child.on('close', () => resolve('The Codex usage response was incomplete.'))
      child.stdout.setEncoding('utf8')
      child.stdout.on('data', (chunk) => {
        buffer += chunk
        let i
        while ((i = buffer.indexOf('\n')) >= 0) {
          const line = buffer.slice(0, i)
          buffer = buffer.slice(i + 1)
          let reply
          try {
            reply = JSON.parse(line)
          } catch {
            continue
          }
          if (reply?.id === 1 || reply?.id === 2) replies[reply.id] = reply
          if (replies[1] && replies[2]) return resolve()
        }
      })
      const send = (x) => child.stdin.write(JSON.stringify(x) + '\n')
      child.stdin.on('error', () => {})
      send({
        method: 'initialize',
        id: 0,
        params: { clientInfo: { name: 'flowmux', title: 'flowmux', version: '0' } },
      })
      send({ method: 'initialized', params: {} })
      send({ method: 'account/rateLimits/read', id: 1 })
      send({ method: 'account/usage/read', id: 2 })
    })
  } finally {
    clearTimeout(timer)
    child.kill()
  }
  // A managed server can return the seat limit but omit account/usage/read.
  if (!replies[1] && !replies[2]) throw Error(missing)
  const out = {}
  try {
    if (!replies[1]) throw Error(missing)
    out.windows = codexWindows(replies[1])
  } catch (e) {
    out.error = e.message
  }
  try {
    if (replies[2]) Object.assign(out, codexTokens(replies[2], today()))
    else out.tokenError = 'Codex did not return token totals.'
  } catch (e) {
    out.tokenError = e.message
  }
  return out
}
// Local calendar day, as GTK counts today's tokens.
const today = (at = Date.now()) => new Date(at).toLocaleDateString('sv')
function codexTokens(reply, day) {
  if (reply.error) {
    codexWindows(reply)
  }
  const result = reply.result
  const invalid = () => Error('The Codex usage response was invalid.')
  if (!result || typeof result !== 'object') throw invalid()
  let lifetime, todayTokens
  if (result.summary != null) {
    if (typeof result.summary !== 'object') throw invalid()
    const n = result.summary.lifetimeTokens
    if (n != null && !Number.isSafeInteger(n)) throw invalid()
    lifetime = n ?? undefined
  }
  if (result.dailyUsageBuckets != null) {
    if (!Array.isArray(result.dailyUsageBuckets)) throw invalid()
    for (const bucket of result.dailyUsageBuckets) {
      if (typeof bucket?.startDate !== 'string' || !Number.isSafeInteger(bucket.tokens))
        throw invalid()
      if (bucket.startDate === day) {
        todayTokens = bucket.tokens
        break
      }
    }
  }
  return { today: todayTokens, lifetime }
}
async function* lines(file) {
  const rl = require('node:readline').createInterface({
    input: require('node:fs').createReadStream(file),
    crlfDelay: Infinity,
  })
  for await (const line of rl) yield line
}
// Files untouched since midnight cannot hold today's entries.
async function recent(dir, match, since, depth = 6) {
  const out = []
  const entries = await fs.readdir(dir, { withFileTypes: true }).catch((e) => {
    if (e.code === 'ENOENT') return []
    throw e
  })
  for (const entry of entries) {
    const file = path.join(dir, entry.name)
    if (entry.isDirectory() && depth > 0) out.push(...(await recent(file, match, since, depth - 1)))
    else if (entry.isFile() && match(entry.name, file)) {
      const stat = await fs.stat(file).catch(() => null)
      if (stat && stat.mtimeMs >= since) out.push(file)
    }
  }
  return out
}
const midnight = () => new Date(new Date().setHours(0, 0, 0, 0)).getTime()
async function claudeTokens(env) {
  const root = path.join(claudeRoot(env), 'projects')
  if (!(await fs.stat(root).catch(() => null))?.isDirectory())
    throw Error('The local Claude usage history was not found.')
  const day = today()
  const seen = new Set()
  let total = 0
  for (const file of await recent(root, (name) => name.endsWith('.jsonl'), midnight())) {
    for await (const line of lines(file)) {
      let entry
      try {
        entry = JSON.parse(line)
      } catch {
        continue
      }
      const at = Date.parse(entry?.timestamp)
      const usage = entry?.message?.usage
      const id = entry?.message?.id || entry?.uuid
      if (entry?.type !== 'assistant' || Number.isNaN(at) || today(at) !== day || !usage || !id)
        continue
      if (seen.has(id)) continue
      seen.add(id)
      for (const key of [
        'input_tokens',
        'output_tokens',
        'cache_creation_input_tokens',
        'cache_read_input_tokens',
      ])
        if (Number.isSafeInteger(usage[key])) total += usage[key]
    }
  }
  return { today: total }
}
async function geminiTokens(env) {
  const home = path.join(env.GEMINI_CLI_HOME || homeOf(env), '.gemini')
  const day = today()
  const messages = new Map()
  const chats = (name, file) =>
    /\.jsonl?$/.test(name) && path.basename(path.dirname(file)) === 'chats'
  for (const file of await recent(path.join(home, 'tmp'), chats, midnight())) {
    for await (const line of lines(file)) {
      let item
      try {
        item = JSON.parse(line)
      } catch {
        continue
      }
      // A resume rewrites the history so far under $set.messages.
      for (const m of [...(Array.isArray(item?.$set?.messages) ? item.$set.messages : []), item]) {
        const at = Date.parse(m?.timestamp)
        const model = m?.model
        if (
          m?.type !== 'gemini' ||
          Number.isNaN(at) ||
          today(at) !== day ||
          typeof m.id !== 'string' ||
          typeof model !== 'string' ||
          !model ||
          model.length > 120 ||
          /[\u0000-\u001f\u007f]/.test(model) ||
          !Number.isSafeInteger(m.tokens?.total)
        )
          continue
        messages.set(m.id, [model, m.tokens.total])
      }
    }
  }
  const byModel = {}
  for (const [model, n] of messages.values()) byModel[model] = (byModel[model] || 0) + n
  const values = Object.values(byModel)
  return { today: values.length ? values.reduce((a, b) => a + b, 0) : undefined, byModel }
}
function antigravityWindows(stdout) {
  let signedOut = false
  for (const line of stdout.split('\n')) {
    let r
    try {
      r = JSON.parse(line)
    } catch {
      continue
    }
    if (r?.num_turns > 0 || (typeof r?.conversation_id === 'string' && r.conversation_id))
      throw Error('This Antigravity CLI did not run /usage as a quota command.')
    if (r?.status === 'SUCCESS' && r.command?.name === 'usage') {
      const out = []
      for (const group of Array.isArray(r.command.data?.groups) ? r.command.data.groups : []) {
        const name = group?.name
        if (typeof name !== 'string' || !name || /[\u0000-\u001f]/.test(name)) continue
        for (const b of Array.isArray(group.buckets) ? group.buckets : []) {
          const left = b?.remaining_fraction
          if (typeof b?.id !== 'string' || !b.id || typeof left !== 'number') continue
          if (left < 0 || left > 1 || b.disabled === true) continue
          const minutes = { '5h': 300, daily: 1440, '24h': 1440, weekly: 10080, '1w': 10080 }[
            b.window
          ]
          const reset = resetAt(b.reset_time)
          out.push({
            id: b.id,
            label:
              minutes !== undefined
                ? durationLabel(minutes)
                : typeof b.name === 'string' && !/[\u0000-\u001f]/.test(b.name)
                  ? b.name
                  : 'Usage limit',
            scope: name,
            used: (1 - left) * 100,
            resets: reset > 0 ? reset : undefined,
          })
        }
      }
      if (out.length) return out
      throw Error('Antigravity reported no account quota.')
    }
    if (r?.status === 'ERROR')
      signedOut ||=
        /sign in|sign-in|log in|not logged|login required|unauthenticated|unauthorized|invalid_grant/.test(
          String(r.error || '').toLowerCase(),
        )
  }
  throw Error(
    signedOut
      ? 'Sign in to refresh Antigravity quotas.'
      : 'Antigravity CLI did not report account quotas.',
  )
}
// Run agy without letting it open a browser, and stop at a login prompt.
function capture(bin, args, options, ms) {
  return new Promise((resolve, reject) => {
    const child = spawn(bin, args, { ...options, stdio: ['ignore', 'pipe', 'pipe'] })
    let out = ''
    const timer = setTimeout(() => {
      child.kill()
      reject(Error('Antigravity quota check timed out.'))
    }, ms)
    child.on('error', () => reject(Error('Could not start Antigravity CLI.')))
    child.stdout.on('data', (d) => {
      out += d
      if (out.length > 512 * 1024) child.kill()
    })
    child.stderr.on('data', (d) => {
      const s = String(d).toLowerCase()
      if (s.includes('to log in') || (s.includes('paste') && s.includes('authorization code'))) {
        child.kill()
        reject(Error('Sign in to refresh Antigravity quotas.'))
      }
    })
    child.on('close', () => {
      clearTimeout(timer)
      resolve(out)
    })
  })
}
async function agyKeyring(env) {
  const run = require('node:util').promisify(execFile)
  const options = { env, timeout: 2000, maxBuffer: 65536 }
  try {
    if (process.platform === 'darwin') {
      await run('/usr/bin/security', ['find-generic-password', '-s', 'gemini', '-a', 'antigravity'], options)
      return true
    }
    // Search unlocked metadata only. Never activate the service or request a secret.
    const { stdout } = await run('/usr/bin/busctl', [
      '--user', '--auto-start=no', '--json=short', 'call',
      'org.freedesktop.secrets', '/org/freedesktop/secrets',
      'org.freedesktop.Secret.Service', 'SearchItems', 'a{ss}', '2',
      'service', 'gemini', 'username', 'antigravity',
    ], options)
    const { type, data } = JSON.parse(stdout)
    return type === 'aoao' && Array.isArray(data[0]) && data[0].length > 0
  } catch {
    return false
  }
}
async function antigravity(env, { secretExists = agyKeyring } = {}) {
  const bin = await usageExecutable(env, 'agy')
  if (!bin) throw Error('Antigravity CLI was not found.')
  const token = await fs
    .stat(path.join(homeOf(env), '.gemini/antigravity-cli/antigravity-oauth-token'))
    .catch(() => null)
  if (!(token?.isFile() && token.size > 0) && !(await secretExists(env)))
    throw Error('Sign in to refresh Antigravity quotas.')
  const work = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-agy-'))
  try {
    for (const opener of ['open', 'xdg-open'])
      await fs.symlink('/usr/bin/true', path.join(work, opener))
    const options = {
      cwd: work,
      env: {
        ...env,
        PATH: work + path.delimiter + commandPath(env, bin),
        AGY_CLI_DISABLE_AUTO_UPDATE: 'true',
        BROWSER: '/usr/bin/false',
        DISPLAY: '',
        WAYLAND_DISPLAY: '',
      },
    }
    const version = /(\d+)\.(\d+)\.(\d+)/.exec(
      (await capture(bin, ['--version'], options, 5000)).trim().split(/\s+/).at(-1) || '',
    )
    const [, a, b, c] = (version || []).map(Number)
    if (!version || a * 1e6 + b * 1e3 + c < 1001011)
      throw Error('Antigravity CLI 1.1.11 or newer is required for quota checks.')
    const out = await capture(
      bin,
      ['-p', '/usage', '--output-format', 'json', '--print-timeout', '20s'],
      options,
      25000,
    )
    return antigravityWindows(out)
  } finally {
    await fs.rm(work, { recursive: true, force: true })
  }
}
// Gemini CLI shows account quotas only in its interactive /model picker.
// Read it once in a pseudo-terminal, as GTK does. Unix only.
function geminiReset(text, now) {
  const m = /^(\d{1,2}):(\d{2})\s*(AM|PM) \(((?:\d+[hm]\s*)+)\)$/.exec(text.trim())
  if (!m) return
  let minutes = 0
  for (const [, n, unit] of m[4].matchAll(/(\d+)([hm])/g)) minutes += unit === 'h' ? n * 60 : +n
  const estimated = now + minutes * 60000
  const day = new Date(estimated)
  const hour = (+m[1] % 12) + (m[3] === 'PM' ? 12 : 0)
  const rounded = Date.UTC(day.getUTCFullYear(), day.getUTCMonth(), day.getUTCDate(), hour, +m[2])
  return [rounded, rounded - 86400000].find((t) => Math.abs(t - estimated) <= 60000)
}
function geminiQuota(text, now = Date.now()) {
  const start = text.lastIndexOf('Model usage')
  const end = text.indexOf('(Press Esc to close)', start)
  if (start < 0 || end < 0) return
  const rows = text
    .slice(start, end)
    .split('\n')
    .slice(1)
    .map((l) => l.trim())
  while (rows.length && !rows[0]) rows.shift()
  const windows = []
  for (const line of rows) {
    const m = /^(.*?)[\s▬━─█░▒▓]+(\d{1,3})%\s*(?:Resets: (.*))?$/.exec(line)
    const used = m && Number(m[2])
    if (!m || used > 100 || !/^[A-Za-z0-9 ._-]{1,64}$/.test(m[1])) break
    windows.push({
      id: m[1],
      label: 'Model quota',
      scope: m[1],
      used,
      resets: m[3] ? geminiReset(m[3], now) : undefined,
    })
  }
  return windows.length ? windows : undefined
}
const quote = (s) => "'" + s.replaceAll("'", "'\\''") + "'"
async function geminiLimits(env) {
  const bin = await usageExecutable(env, 'gemini')
  if (!bin) throw Error('Gemini CLI was not found.')
  const work = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-gemini-'))
  // The model picker renders account quotas. Trust only this empty directory for the probe.
  const args = [bin, '--skip-trust', '--screen-reader', '--extensions', 'none']
  args.push('--allowed-mcp-server-names', 'flowmux-usage-probe', '--prompt-interactive', '/model')
  const command = 'stty cols 150 rows 60 2>/dev/null; exec ' + args.map(quote).join(' ')
  const child = spawn(
    '/usr/bin/script',
    process.platform === 'darwin'
      ? ['-q', '/dev/null', '/bin/sh', '-c', command]
      : ['-qfec', command, '/dev/null'],
    {
      cwd: work,
      env: { ...env, PATH: commandPath(env, bin), NO_BROWSER: 'true', NO_COLOR: '1', TERM: 'xterm-256color', TZ: 'UTC' },
      // macOS script refuses a socket for stdin; /dev/null still gives the CLI a terminal.
      stdio: ['ignore', 'pipe', 'ignore'],
    },
  )
  try {
    return await new Promise((resolve, reject) => {
      let text = ''
      const unavailable = () =>
        reject(
          Error(
            'Gemini CLI did not report account quotas. Use /model in Gemini CLI to check availability.',
          ),
        )
      const timer = setTimeout(unavailable, 15000)
      child.on('error', unavailable)
      child.on('close', unavailable)
      child.stdout.on('data', (chunk) => {
        // eslint-disable-next-line no-control-regex
        text += chunk
          .toString()
          .replace(/\x1b(\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(\x07|\x1b\\)|[@-Z\\-_])/g, '')
        if (text.length > 256 * 1024) return unavailable()
        if (text.includes('no longer supported for Gemini Code Assist for individuals'))
          reject(
            Error('Gemini Code Assist for individuals no longer supplies quotas to Gemini CLI.'),
          )
        else if (/How would you like to authenticate|Paste the authorization code/.test(text))
          reject(Error('Sign in to an eligible account in Gemini CLI to view quotas.'))
        else if (text.includes('(Press Esc to close)')) {
          const windows = geminiQuota(text.replaceAll('\r', ''))
          if (windows) resolve(windows)
          else unavailable()
        } else return
        clearTimeout(timer)
      })
    })
  } finally {
    child.kill('SIGKILL')
    await fs.rm(work, { recursive: true, force: true })
  }
}
// GTK probes again after ten minutes, and not after a failure until it is asked to.
let geminiProbe
function geminiWindows(env, now = Date.now(), asked = false) {
  if (asked || !geminiProbe || (!geminiProbe.failed && now - geminiProbe.at >= 600000)) {
    const probe = { at: now, value: geminiLimits(env) }
    probe.value.catch(() => (probe.failed = true))
    geminiProbe = probe
  }
  return geminiProbe.value
}
// Team reads the same per-profile, five-minute observations as GTK. Keep
// private diagnostics and token totals out of the files even on error.
function publishTeamUsage(env, core) {
  const { createHash } = require('node:crypto')
  const { mkdirSync, realpathSync } = require('node:fs')
  const { save } = require('./profile.cjs')
  const home = env.HOME || os.homedir()
  const state =
    env.XDG_STATE_HOME ||
    (process.platform === 'darwin'
      ? env.XDG_DATA_HOME || path.join(home, 'Library/Application Support')
      : path.join(home, '.local/state'))
  const dir = path.join(state, 'flowmux', 'team-usage')
  mkdirSync(dir, { recursive: true, mode: 0o700 })
  for (const [name, root] of [
    ['Codex', env.CODEX_HOME || path.join(home, '.codex')],
    ['Claude', claudeRoot(env)],
  ]) {
    const agent = name.toLowerCase()
    let profile = path.resolve(root)
    try {
      profile = realpathSync(profile)
    } catch (e) {
      if (e.code !== 'ENOENT') throw e
    }
    const key = agent + '-' + createHash('sha256').update(profile).digest('hex')
    const snapshot = { schema: 1, agent, profile, collected_at: Math.floor(core.at / 1000) }
    if (core[name].windows)
      snapshot.windows = core[name].windows.map(({ scope, used, resets }) => ({
        scope: scope ?? null,
        used_percent: used,
        resets_at: Number.isFinite(resets) ? Math.floor(resets / 1000) : null,
      }))
    else snapshot.error = 'Usage refresh unavailable'
    save(path.join(dir, key + '.json'), snapshot)
  }
}

// Each provider and field reports its own failure; the rest still shows.
const field = (p, key, error) =>
  p.then(
    (value) => (key ? { [key]: value } : value),
    (e) => ({ [error]: e.message }),
  )

async function coreLimits(env, deps) {
  const [Claude, Codex] = await Promise.all([
    field(claude(env, deps), 'windows', 'error'),
    field(codex(env), null, 'error'),
  ])
  const core = { Claude, Codex, at: Date.now() }
  if (process.platform !== 'win32') {
    try {
      publishTeamUsage(env, core)
    } catch (e) {
      console.warn('Could not publish Team usage', e.code)
    }
  }
  return core
}

async function planLimits(env, deps, core) {
  const [limits, claudeToday, gemini, geminiQuotas, agy] = await Promise.all([
    core,
    field(claudeTokens(env), null, 'tokenError'),
    field(geminiTokens(env), null, 'tokenError'),
    process.platform === 'win32'
      ? undefined
      : field(
          (deps.geminiWindows || geminiWindows)(env, Date.now(), deps.refresh === true || (deps.retry && geminiProbe?.failed)),
          'windows',
          'error',
        ),
    // GTK checks Antigravity on Unix only.
    process.platform === 'win32' ? undefined : field(antigravity(env, deps), 'windows', 'error'),
  ])
  return {
    Claude: { ...limits.Claude, ...claudeToday },
    Codex: limits.Codex,
    'Gemini CLI': { ...geminiQuotas, ...gemini },
    ...(agy && { Antigravity: agy }),
    at: Date.now(),
  }
}
function lastSuccess(previous, plans) {
  let retry = false
  for (const [name, row] of Object.entries(plans)) {
    if (!row || name === 'at') continue
    const old = previous?.[name]
    for (const [stamp, keys, error] of [
      ['tokensAt', ['today', 'lifetime', 'byModel'], row.tokenError || row.error],
      ['limitsAt', ['windows'], row.error],
    ]) {
      if (keys.some(k => row[k] != null)) row[stamp] = plans.at
      else if (error && !/not found|login|sign in|account changed|unauthorized|forbidden/i.test(error)) {
        if (!/429|rate limit|not support|newer|no account quota/i.test(error)) retry = true
        if (!old?.[stamp] || (stamp === 'tokensAt' && today(old[stamp]) !== today(plans.at))) continue
        row[stamp] = old[stamp]
        for (const key of keys) if (old[key] != null) row[key] = old[key]
      }
    }
  }
  if (retry) plans.retry = true
  return plans
}
module.exports = {
  lastSuccess,
  planLimits,
  coreLimits,
  publishTeamUsage,
  claudeWindows,
  codexWindows,
  codexTokens,
  codex,
  claudeTokens,
  geminiTokens,
  geminiQuota,
  geminiLimits,
  geminiWindows,
  antigravityWindows,
  durationLabel,
  today,
}
