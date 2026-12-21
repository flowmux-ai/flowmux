// SPDX-License-Identifier: GPL-3.0-or-later
// chat-history.json remains a small compatibility snapshot. The journal owns
// complete exchanges, including older sessions displaced from that snapshot.
const fs = require('node:fs')
const path = require('node:path')
function journal(dir, write, run) {
  const file = path.join(dir, 'transcripts.sqlite')
  const stat = fs.lstatSync(file, { throwIfNoEntry: false })
  if (!stat && !write) return
  if (stat && !stat.isFile()) throw Error('Invalid transcript journal')
  if (!stat) fs.closeSync(fs.openSync(file, 'wx', 0o600))
  const db = new (require('node:sqlite').DatabaseSync)(file, { readOnly: !write })
  try {
    if (write) {
      db.exec('CREATE TABLE IF NOT EXISTS messages (seq INTEGER PRIMARY KEY, session TEXT, row TEXT); CREATE INDEX IF NOT EXISTS session_messages ON messages(session, seq); BEGIN IMMEDIATE')
    }
    const result = run(db)
    if (write) db.exec('COMMIT')
    return result
  } finally {
    db.close()
  }
}
function append(dir, legacy, key, exchange = []) {
  journal(dir, true, (db) => {
    const exists = db.prepare('SELECT 1 FROM messages WHERE session=? LIMIT 1')
    const insert = db.prepare('INSERT INTO messages(session,row) VALUES(?,?)')
    for (const [id, rows] of Object.entries(legacy))
      if (!exists.get(id)) for (const row of rows) insert.run(id, JSON.stringify(row))
    for (const row of exchange) insert.run(key, JSON.stringify(row))
  })
}
function transcript(dir, key) {
  return journal(dir, false, (db) => {
    const rows = db.prepare('SELECT row FROM messages WHERE session=? ORDER BY seq').all(key)
    if (rows.length) return rows.map(({ row }) => JSON.parse(row))
  })
}
function firstPrompts(dir, keys) {
  return journal(dir, false, (db) => {
    const prompts = new Map()
    const first = db.prepare(`SELECT substr(json_extract(row, '$.body'), 1, 120) AS prompt
      FROM messages WHERE session=? AND json_extract(row, '$.own')
      AND json_extract(row, '$.receiptOnly') IS NOT 1 ORDER BY seq LIMIT 1`)
    for (const key of keys) prompts.set(key, first.get(key)?.prompt)
    return prompts
  })
}
function exportAll(dir, messages) {
  journal(dir, false, (db) => {
    let last
    for (const { session, row } of db.prepare('SELECT session,row FROM messages ORDER BY session,seq').iterate()) {
      if (last !== session) {
        last = session
        messages[session] = []
      }
      messages[session].push(JSON.parse(row))
    }
  })
  return messages
}
function verify(dir, key, index, prompt, result) {
  if (!Number.isSafeInteger(index) || index < 0) return false
  return journal(dir, true, db => {
    const found = db.prepare('SELECT seq,row FROM messages WHERE session=? ORDER BY seq LIMIT 1 OFFSET ?').get(key, index)
    if (!found) return false
    const row = JSON.parse(found.row)
    if (!row.own || row.steered || row.receiptOnly || row.body !== prompt) return false
    row.verifications = [...(row.verifications || []).slice(-4), result]
    db.prepare('UPDATE messages SET row=? WHERE seq=?').run(JSON.stringify(row), found.seq)
    return true
  })
}
module.exports = { verify, append, transcript, firstPrompts, exportAll }
