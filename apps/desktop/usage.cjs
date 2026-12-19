// SPDX-License-Identifier: GPL-3.0-or-later
// Keep CLI identities out of the ledger and never estimate missing prices.
const { createHash } = require('node:crypto')
const { execFile } = require('node:child_process')
const fingerprint = (value) => createHash('sha256').update(value).digest('hex').slice(0, 24)
function owner(provider, info) {
  if (typeof info?.email !== 'string' || !info.email.trim()) return
  return fingerprint(
    JSON.stringify([
      provider,
      info.email.trim().toLowerCase(),
      info.orgId || info.workspaceId || null,
    ]),
  )
}
function claudeOwner() {
  return new Promise((resolve) => {
    execFile(
      'claude',
      ['auth', 'status', '--json'],
      { timeout: 5000, windowsHide: true, maxBuffer: 65536 },
      (err, stdout) => {
        try {
          const info = !err && JSON.parse(stdout)
          resolve(info?.loggedIn ? owner('claude', info) : undefined)
        } catch {
          resolve()
        }
      },
    )
  })
}
function record(ledger, session, turn) {
  const { provider, sessionId } = session
  const { input_tokens: input, output_tokens: output, cost } = turn.stats.usage
  if (![input, output].every((n) => Number.isSafeInteger(n) && n >= 0)) return false
  const id = turn.stats.owner || 'unknown'
  const key = provider + '-' + id
  // An account lookup may time out on just one delivery. A provider's
  // session and checkpoint still identify the same billable turn.
  const identity = turn.checkpoint || turn.usageId
  const receipt = identity && fingerprint(JSON.stringify([sessionId, identity]))
  if (
    receipt &&
    Object.values(ledger).some(
      (entry) => entry.provider === provider && entry.recent?.includes(receipt),
    )
  )
    return false
  const row = (ledger[key] ||= {
    provider,
    account: id.slice(0, 8),
    input: 0,
    output: 0,
    cost: 0,
    missing: 0,
    recent: [],
  })
  if (receipt) {
    row.recent.push(receipt)
    if (row.recent.length > 512) row.recent.shift()
  }
  row.input += input
  row.output += output
  if (Number.isFinite(cost) && cost >= 0) row.cost += cost
  else row.missing++
  return true
}
module.exports = { owner, claudeOwner, record }
