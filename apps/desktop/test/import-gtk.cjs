// SPDX-License-Identifier: GPL-3.0-or-later
// Seed an isolated v5 state file and history database without a running GTK app.
const fs = require('node:fs')
const path = require('node:path')
const os = require('node:os')
const { randomUUID } = require('node:crypto')
const assert = require('node:assert/strict')
const { DatabaseSync } = require('node:sqlite')
const { migrate } = require('../tools/import-gtk.cjs')
const { read } = require('../profile.cjs')
const { spawnSync } = require('node:child_process')
const source = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-import-')))
const profile = path.join(source, 'new')
const snapshot = path.join(source, 'state.json')
const workspace = randomUUID(),
  chat = randomUUID(),
  terminal = randomUUID()
const native = 'bbbbbbbb-aaaa-4444-8888-dddddddddddd'
const shellSession = randomUUID()
const state = {
  schema_version: 5,
  active_workspace: workspace,
  workspaces: [
    {
      id: workspace,
      name: 'GTK',
      location: { type: 'team', root_dir: source },
      surfaces: [
        {
          root_pane: {
            kind: 'leaf',
            id: randomUUID(),
            content: {
              type: 'tabs',
              active: chat,
              surfaces: [
                {
                  id: terminal,
                  title: 'Terminal',
                  shell_binding: { instance: randomUUID() },
                  scrollback: 'safe\x07',
                  kind: { type: 'terminal', cwd: source, shell: 'ignored' },
                },
                { id: chat, title: 'Codex', kind: { type: 'chat', agent: 'codex', cwd: source } },
                {
                  id: randomUUID(),
                  title: 'secret',
                  kind: { type: 'browser', initial_url: 'https://example.org/?secret=1#secret' },
                },
              ],
            },
          },
        },
      ],
    },
  ],
}
const db = new DatabaseSync(path.join(source, 'chat-history.sqlite3'))
db.exec(
  'CREATE TABLE chats (id TEXT PRIMARY KEY,agent TEXT,cwd BLOB,modified INTEGER,native_id TEXT); CREATE TABLE chat_records(chat_id TEXT,payload TEXT)',
)
db.prepare('INSERT INTO chats VALUES(?,?,?,?,?)').run(
  chat,
  'Codex',
  Buffer.from(source),
  Date.now(),
  native,
)
const insert = db.prepare('INSERT INTO chat_records VALUES(?,?)')
for (const r of [
  { type: 'begin', prompt: 'GTK prompt' },
  { type: 'text', id: '1', kind: 'reasoning', text: 'private' },
  { type: 'text', id: '2', kind: 'answer', text: 'GTK ' },
  { type: 'text', id: '2', kind: 'answer', append: true, text: 'response' },
])
  insert.run(chat, JSON.stringify(r))
db.close()
fs.writeFileSync(snapshot, JSON.stringify(state))
fs.writeFileSync(path.join(source, 'claude.json'), JSON.stringify({ [terminal]: shellSession }))
assert.equal(migrate(snapshot, profile, source).sessions, 2)
assert.throws(() => migrate(snapshot, profile), /new profile/)
assert.equal(fs.readFileSync(snapshot, 'utf8'), JSON.stringify(state))
const get = (key) => read(path.join(profile, key + '.json'))
assert.equal(get('sessions')[shellSession].surface, undefined)
assert.equal(get('sessions')[native].surface, chat)
assert.equal(get('history')[terminal], 'safe')
assert.doesNotMatch(JSON.stringify(get('layout')), /shell_binding|ignored|secret/)
assert.doesNotMatch(JSON.stringify(get('chat-history')), /private/)
const result = spawnSync(require('electron'), ['.', '--integration-test'], {
  cwd: path.resolve(__dirname, '..'),
  stdio: 'inherit',
  timeout: 60000,
  windowsHide: true,
  env: {
    ...process.env,
    FLOWMUX_DESKTOP_PROFILE: profile,
    FLOWMUX_DESKTOP_CWD: source,
    FLOWMUX_TEST_IMPORT: '1',
  },
})
if (result.error) throw result.error
assert.equal(result.status, 0)
assert.equal(get('chat-history')[native].at(-1).body, 'Later response')
fs.rmSync(source, { recursive: true, force: true, maxRetries: 5 })
