// SPDX-License-Identifier: GPL-3.0-or-later
// Plan limits, as in GTK's usage popover. Tokens stay in this process; only
// windows and error text reach the renderer.
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { spawn, execFile } = require('node:child_process')
const { executable } = require('./team-check.cjs')
const FABLE = 'top:seven_day_fable'
const number = (v) => {
  const n = typeof v === 'string' ? Number(v.trim()) : v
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
  if (model) return ['display_name', 'id'].some((k) => /^(claude-)?fable$/i.test(String(model[k] ?? '').trim()))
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
async function claude(env, { request = fetch, secret = keychain } = {}) {
  const root = env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude')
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
    res = await request('https://api.anthropic.com/api/oauth/usage', {
      headers: {
        authorization: 'Bearer ' + token,
        'anthropic-beta': 'oauth-2025-04-20',
        accept: 'application/json',
      },
      signal: AbortSignal.timeout(10000),
    })
  } catch (e) {
    throw Error(
      e.name === 'TimeoutError'
        ? 'The Claude usage request timed out.'
        : 'Could not connect to the usage service.',
    )
  }
  if (res.status === 401 || res.status === 403)
    throw Error('Run Claude once to refresh the local login.')
  if (!res.ok) throw Error('The Claude usage service returned HTTP ' + res.status + '.')
  return claudeWindows(await res.json().catch(() => null))
}
async function codex(env) {
  const bin = await executable(env, 'codex')
  if (!bin) throw Error('Codex CLI was not found.')
  const child = spawn(bin, ['app-server'], {
    env: { ...env, PATH: path.dirname(bin) + path.delimiter + (env.PATH || env.Path || '') },
    stdio: ['pipe', 'pipe', 'ignore'],
    windowsHide: true,
    shell: process.platform === 'win32' && /\.(cmd|bat)$/i.test(bin),
  })
  try {
    return await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(Error('The Codex usage request timed out.')), 10000)
      let buffer = ''
      child.on('error', () => reject(Error('Could not start the Codex usage collector.')))
      child.on('exit', () => reject(Error('The Codex usage response was incomplete.')))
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
          if (reply.id !== 1) continue
          clearTimeout(timer)
          try {
            resolve(codexWindows(reply))
          } catch (e) {
            reject(e)
          }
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
    })
  } finally {
    child.kill()
  }
}
// Each provider reports its own failure; the other still shows.
async function planLimits(env = process.env, deps) {
  const settle = (p) =>
    p.then(
      (windows) => ({ windows }),
      (e) => ({ error: e.message }),
    )
  const [a, b] = await Promise.all([settle(claude(env, deps)), settle(codex(env))])
  return { Claude: a, Codex: b, at: Date.now() }
}
module.exports = { planLimits, claudeWindows, codexWindows, durationLabel }
