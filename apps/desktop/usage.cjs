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
async function claudeOwner() {
  // The desktop's own PATH can lack the CLI that the chat found.
  const { agentDirectory, chatEnv, program } = require('./chat.cjs')
  const agentDir = await agentDirectory('claude')
  const bin = program('claude')
  return new Promise((resolve) => {
    execFile(
      bin.shell ? '"' + bin.file + '"' : bin.file,
      ['auth', 'status', '--json'],
      {
        env: chatEnv('claude', process.env, { agentDir }),
        timeout: 5000,
        windowsHide: true,
        maxBuffer: 65536,
        ...(bin.shell ? { shell: true } : {}),
      },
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
// Archive only receipts already accounted for in the previous JSON ledger.
// A crash between the archive commit and JSON rename leaves harmless overlap.
// A new charge stays in the same atomic write as its receipt.
function archived(file, provider, receipt, recent) {
  const { DatabaseSync } = require('node:sqlite')
  const db = new DatabaseSync(file)
  try {
    db.exec(
      'CREATE TABLE IF NOT EXISTS receipts (provider TEXT, id TEXT, PRIMARY KEY(provider,id)) WITHOUT ROWID',
    )
    if (db.prepare('SELECT 1 FROM receipts WHERE provider=? AND id=?').get(provider, receipt))
      return true
    if (recent?.length >= 512) {
      db.exec('BEGIN')
      const insert = db.prepare('INSERT OR IGNORE INTO receipts VALUES (?,?)')
      for (const id of recent.slice(0, 256)) insert.run(provider, id)
      db.exec('COMMIT')
      recent.splice(0, 256)
    }
    return false
  } finally {
    db.close()
  }
}
function record(ledger, session, turn, archive) {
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
  if (receipt && archive) {
    const recent = ledger[key]?.recent
    if (
      (recent?.length >= 512 || require('node:fs').existsSync(archive)) &&
      archived(archive, provider, receipt, recent)
    )
      return false
  }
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
    if (!archive && row.recent.length > 512) row.recent.shift()
  }
  row.input += input
  row.output += output
  if (Number.isFinite(cost) && cost >= 0) row.cost += cost
  else row.missing++
  return true
}
module.exports = { owner, claudeOwner, record }
