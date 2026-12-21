// SPDX-License-Identifier: GPL-3.0-or-later
// Import a large synthetic GTK v5 profile and open it.
// FLOWMUX_TEST_LARGE=SPACESxTERMINALSxCHATS, 15x8x2 by default.
// Use --offline for the migration and snapshot checks without spawning PTYs.
const fs = require('node:fs')
const path = require('node:path')
const os = require('node:os')
const assert = require('node:assert/strict')
const { randomUUID } = require('node:crypto')
const { DatabaseSync } = require('node:sqlite')
const { spawnSync } = require('node:child_process')
const { migrate } = require('../tools/import-gtk.cjs')
const [spaces, terminals, chats] = (process.env.FLOWMUX_TEST_LARGE || '15x8x2')
  .split('x')
  .map(Number)
const source = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-large-')))
const profile = path.join(source, 'new')
// GTK keeps up to 256 KiB of styled VTE output per terminal.
let html = '<pre>',
  rows = 0
for (; Buffer.byteLength(html) < 250 * 1024; rows++)
  html +=
    '<span style="background-color:#38734c"><font color="#00ccff"><b>row ' +
    rows +
    ' 한글 &amp; color</b></font></span> plain text ' +
    'x'.repeat(40) +
    '\n'
html += '</pre>'
const db = new DatabaseSync(path.join(source, 'chat-history.sqlite3'))
db.exec(
  'CREATE TABLE chats (id TEXT PRIMARY KEY,agent TEXT,cwd BLOB,modified INTEGER,native_id TEXT); CREATE TABLE chat_records(chat_id TEXT,payload TEXT)',
)
const chat = db.prepare('INSERT INTO chats VALUES(?,?,?,?,?)')
const record = db.prepare('INSERT INTO chat_records VALUES(?,?)')
db.exec('BEGIN')
const workspaces = []
for (let w = 0; w < spaces; w++) {
  const surfaces = []
  for (let c = 0; c < chats; c++) {
    const id = randomUUID()
    surfaces.push({ id, title: 'Codex', kind: { type: 'chat', agent: 'codex', cwd: source } })
    chat.run(id, 'Codex', Buffer.from(source), Date.now(), randomUUID())
    // More than the importer's 512 KiB transcript window.
    for (let k = 0; k < 400; k++) {
      record.run(id, JSON.stringify({ type: 'begin', prompt: 'prompt ' + k }))
      const text = 'answer ' + k + ' ' + 'a'.repeat(1500)
      record.run(id, JSON.stringify({ type: 'text', id: String(k), kind: 'answer', text }))
      record.run(id, JSON.stringify({ type: 'finished', status: 'Completed', elapsed: 3 }))
    }
  }
  for (let t = 0; t < terminals; t++)
    surfaces.push({
      id: randomUUID(),
      title: 'Terminal ' + t,
      scrollback: { format: 'vte_html', content: html },
      kind: { type: 'terminal', cwd: source },
    })
  const pane = (i) => ({
    kind: 'leaf',
    id: randomUUID(),
    content: {
      type: 'tabs',
      active: surfaces[i].id,
      surfaces: surfaces.filter((_, j) => j % 2 === i),
    },
  })
  workspaces.push({
    id: randomUUID(),
    name: 'Large ' + w,
    location: { type: 'local', root_dir: source },
    surfaces: [
      {
        root_pane: {
          kind: 'split',
          id: randomUUID(),
          direction: 'horizontal',
          ratio: 0.5,
          first: pane(0),
          second: pane(1),
        },
      },
    ],
  })
}
db.exec('COMMIT')
db.close()
const state = path.join(source, 'state.json')
fs.writeFileSync(
  state,
  JSON.stringify({ schema_version: 5, active_workspace: workspaces[0].id, workspaces }),
)
const started = Date.now()
const result = migrate(state, profile)
assert.deepEqual(fs.readFileSync(path.join(profile, 'gtk-backup/state.json')), fs.readFileSync(state))
console.log('Imported', fs.statSync(state).size, 'bytes in', Date.now() - started, 'ms', result)
assert.equal(result.workspaces, spaces)
assert.equal(result.sessions, spaces * chats)
const get = (name) => JSON.parse(fs.readFileSync(path.join(profile, name + '.json'), 'utf8'))
assert.equal(Object.keys(get('sessions')).length, spaces * chats)
const history = Object.values(get('history'))
assert.equal(history.length, spaces * terminals)
// Every terminal retains recent rows, even when the total budget is full.
const kept = history.filter((h) => h.text)
assert.equal(kept.length, history.length)
const trimmed = kept.filter((h) => !h.text.includes('row 0 '))
assert.ok(kept.every((h) => h.text.includes('row ' + (rows - 1) + ' ')))
assert.ok(trimmed.every((h) => h.text.startsWith('[Earlier terminal output was trimmed]')))
if (history.length >= 120) assert.equal(trimmed.length, history.length)
if (history.length <= 4) assert.equal(trimmed.length, 0)
assert.equal(result.warnings.some((w) => w.includes('newest output')), trimmed.length > 0)
assert.ok(fs.statSync(path.join(profile, 'history.json')).size <= 8 * 1024 * 1024)
if (process.argv.includes('--offline')) {
  console.log('Checked histories without launching shells:', history.length, 'trimmed:', trimmed.length)
  fs.rmSync(source, { recursive: true, force: true, maxRetries: 5 })
  return
}
const run = spawnSync(require('electron'), ['.', '--integration-test'], {
  cwd: path.resolve(__dirname, '..'),
  stdio: 'inherit',
  timeout: 180000,
  windowsHide: true,
  env: {
    ...process.env,
    FLOWMUX_DESKTOP_PROFILE: profile,
    FLOWMUX_DESKTOP_CWD: source,
    FLOWMUX_TEST_IMPORT: 'large',
    FLOWMUX_TEST_LARGE_SPACES: String(spaces),
  },
})
if (run.error) throw run.error
assert.equal(run.status, 0)
assert.equal(Object.keys(get('sessions')).length, spaces * chats)
const restored = Object.values(get('history'))
assert.equal(restored.length, spaces * terminals)
assert.equal(restored.filter((h) => h.text.includes('한글 & color')).length, history.length)
assert.ok(fs.statSync(path.join(profile, 'history.json')).size <= 8 * 1024 * 1024)
if (process.env.FLOWMUX_CAPTURE) console.log('Test profile', profile)
else fs.rmSync(source, { recursive: true, force: true, maxRetries: 5 })
