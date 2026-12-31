// SPDX-License-Identifier: GPL-3.0-or-later
// Seed an isolated v5 state file and history database without a running GTK app.
const fs = require('node:fs')
const path = require('node:path')
const os = require('node:os')
const { randomUUID, createHash } = require('node:crypto')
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
const editor = randomUUID()
const file = path.join(source, '문서.md')
const original = '\ufeff# Saved\r\n'
fs.writeFileSync(file, original)
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex')
const canonical = (p) => path.toNamespacedPath(fs.realpathSync.native(p))
const workspaceId = sha(canonical(source))
const snapshotDir = path.join(source, 'editor-recovery', workspaceId)
const snapshotName = sha(editor) + '-' + sha(canonical(file)) + '.json'
const recovery = JSON.stringify({
  formatVersion: 1,
  workspaceId,
  identityPath: canonical(file),
  baseHash: sha(original),
  documentVersion: 2,
  content: '# Restored 한글\n',
  encoding: 'utf8_bom',
  lineEnding: 'cr_lf',
})
fs.mkdirSync(snapshotDir, { recursive: true })
fs.writeFileSync(path.join(snapshotDir, snapshotName), recovery)
fs.writeFileSync(
  path.join(snapshotDir, sha(randomUUID()) + '-' + sha(canonical(file)) + '.json'),
  'unrelated',
)
const { png } = require('./local-image.cjs')
const image = sha(png).slice(0, 32)
const imageDir = path.join(source, 'chat-images')
fs.mkdirSync(imageDir)
fs.writeFileSync(path.join(imageDir, image + '.png'), png)
fs.writeFileSync(path.join(imageDir, 'f'.repeat(32) + '.png'), 'unrelated')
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
                  scrollback: {
                    format: 'vte_html',
                    content:
                      '<pre><span style="background-color:#38734c"><font color="#00ccff"><b>GTK 한글 &amp; color</b></font></span>\n<strike>previous</strike> output&#7;</pre>',
                  },
                  kind: { type: 'terminal', cwd: source, shell: 'ignored' },
                },
                { id: chat, title: 'Codex', kind: { type: 'chat', agent: 'codex', cwd: source } },
                {
                  id: editor,
                  title: '문서.md',
                  kind: {
                    type: 'editor',
                    workspace_root: source,
                    session: {
                      open_files: [{ path: file }],
                      active_file: file,
                    },
                  },
                },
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
db.exec('PRAGMA journal_mode=WAL')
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
// Exercise GTK's non-UUID providers and separate per-terminal session indexes.
const extra = structuredClone(state)
const tabs = extra.workspaces[0].surfaces[0].root_pane.content
tabs.surfaces = [tabs.surfaces[0]]
const sharedChat = randomUUID()
const sharedShell = randomUUID()
const providers = [
  ['OpenCode', 'ses_test01', 'ses_shell01'],
  ['Antigravity', sharedChat, sharedShell],
  ['Gemini', sharedChat, sharedShell],
  ['Cline', '123_abc', '234_def'],
]
for (const [agent, session, shell] of providers) {
  const id = randomUUID()
  tabs.surfaces.push({ id, title: agent, kind: { type: 'chat', agent, cwd: source } })
  tabs.active = id
  db.prepare('INSERT INTO chats VALUES(?,?,?,?,?)').run(
    id,
    agent,
    Buffer.from(source),
    123,
    session,
  )
  insert.run(id, JSON.stringify({ type: 'begin', prompt: 'Hello ' + agent }))
  if (agent === 'Gemini') {
    insert.run(id, JSON.stringify({ type: 'work', id: 'tool', title: 'Read', detail: 'test' }))
    insert.run(id, JSON.stringify({ type: 'finished', status: 'Completed', elapsed: 2,
      verifications: [{ command: 'check', output: 'passed', exit_code: 0, elapsed_ms: 5 }] }))
    for (let n = 0; n < 2100; n++) insert.run(id, JSON.stringify({ type: 'session' }))
  }
  if (agent === 'OpenCode') {
    insert.run(id, JSON.stringify({ type: 'text', id: 'answer', kind: 'answer', text: 'Hello' }))
    insert.run(id, JSON.stringify({ type: 'finished', status: 'Completed', elapsed: 90 }))
  }
  fs.writeFileSync(
    path.join(source, agent.toLowerCase() + '.json'),
    JSON.stringify({ [terminal]: shell }),
  )
}
const storage = {
  environment: { CLINE_DATA_DIR: source, CLINE_DIR: source },
  arguments: ['--data-dir', source, '--config', source],
}
const scoped = (context) =>
  fs.writeFileSync(path.join(source, 'cline.json'), JSON.stringify({
    [terminal]: { session_id: '234_def', context },
  }))
scoped(storage)
const remote = randomUUID()
const tmux = 'flowmux-' + remote.replaceAll('-', '')
const kind = { type: 'ssh_terminal', tmux_session: tmux, cwd: '/srv/project' }
const config = {
  target: { host: 'example.invalid', user: 'dev', port: 2222, identity_file: file, config_file: snapshot },
  cwd: '/srv',
  tmux: true,
}
config.forwards = [
  { id: randomUUID(), remote_port: 8080, local_port: null, https: false },
  { id: randomUUID(), remote_port: 443, local_port: 9443, https: true },
]
extra.workspaces.push({
  id: randomUUID(),
  name: 'Remote',
  location: { type: 'ssh', config },
  surfaces: [
    {
      root_pane: {
        kind: 'leaf',
        id: randomUUID(),
        content: { type: 'tabs', active: remote, surfaces: [{ id: remote, title: 'SSH', kind }] },
      },
    },
  ],
})
// One unbroken line can exceed the profile budget after JSON escaping.
extra.workspaces[1].surfaces[0].root_pane.content.surfaces[0].scrollback =
  'oldest' + '"\\'.repeat(63 * 1024) + '한글🌊'.repeat(900) + 'Remote output'
// GTK's owned saves keep focus on the last saved window, not at the top level.
extra.workspaces[0].custom_title = 'Terminal'
extra.active_workspace = null
extra.windows = extra.workspaces.map(({ id }) => ({ workspace_order: [id], active_workspace: id }))
extra.windows.push({ workspace_order: [], active_workspace: null })
fs.writeFileSync(snapshot, JSON.stringify(extra))
const report = migrate(snapshot, profile, source)
assert.equal(report.sessions, 8)
assert.match(report.warnings.join(' '), /2 SSH forwards/)
const imported = read(path.join(profile, 'sessions.json'))
assert.deepEqual(imported['234_def'].context, storage)
assert.match(report.warnings.join(' '), /SSH config/)
assert.match(report.warnings.join(' '), /CLINE_DATA_DIR/)
const rows = read(path.join(profile, 'chat-history.json'))
for (const [agent, session, shell] of providers) {
  const provider = agent === 'Antigravity' ? 'agy' : agent.toLowerCase()
  const key = (id) => imported[id].provider === provider ? id : provider + '/' + id
  assert.equal(imported[key(session)].provider, provider)
  assert.equal(imported[key(shell)].provider, provider)
  assert.equal(rows[key(session)][0].body, 'Hello ' + agent)
  if (agent === 'Gemini') {
    const [first] = require('../transcript-store.cjs').transcript(profile, key(session))
    assert.equal(first.work[0].detail, 'test')
    assert.equal(first.verifications[0].output, 'passed')
  }
  fs.unlinkSync(path.join(source, agent.toLowerCase() + '.json'))
}
const layout = read(path.join(profile, 'layout.json'))
assert.equal(layout.current, layout.spaces[1].id)
assert.equal(layout.spaces[0].name, 'Terminal')
assert.deepEqual(layout.spaces.map((w) => w.name_locked), [true, false])
assert.notEqual(layout.current, extra.workspaces[1].id)
assert.deepEqual(read(path.join(profile, 'ssh-ports.json'))[layout.current], config.forwards)
const remoteHistory = read(path.join(profile, 'history.json'))[remote]
assert.ok(remoteHistory.endsWith('한글🌊Remote output'), 'Missing newest remote output')
assert.match(remoteHistory, /^\[Earlier terminal output was trimmed\]/)
assert.doesNotMatch(remoteHistory, /oldest|�/)
assert.ok(Buffer.byteLength(JSON.stringify(remoteHistory)) <= 256 * 1024)
assert.match(report.warnings.join(' '), /newest output/)
assert.deepEqual(layout.spaces[1].ssh, {
  host: 'dev@example.invalid',
  identity_file: file,
  config_file: snapshot,
  port: 2222,
  cwd: '/srv',
  tmux: true,
})
assert.deepEqual(layout.ssh[remote], {
  ...layout.spaces[1].ssh,
  cwd: '/srv/project',
  gtk_tmux: true,
})
const bin = path.join(source, 'test bin')
fs.mkdirSync(bin)
if (process.platform !== 'win32') {
  fs.writeFileSync(path.join(bin, 'cline'),
    '#!/bin/sh\nprintf "%s\\n" "$@" "$CLINE_DIR" "$CLINE_DATA_DIR" "${CLINE_SESSION_DATA_DIR-unset}" > scoped.txt\nread -r done\n',
    { mode: 0o755 })
}
const back = path.join(profile, 'back')
const { exportGtk } = require('../tools/export-gtk.cjs')
const sshBack = path.join(source, 'ssh-back')
const sshAgain = path.join(source, 'ssh-again')
exportGtk(profile, sshBack)
const sshState = read(path.join(sshBack, 'state.json'))
assert.deepEqual(sshState.workspaces[1].location.config, config)
assert.equal(sshState.workspaces[1].surfaces[0].kind.type, 'ssh_terminal')
assert.deepEqual(sshState.workspaces[1].surfaces[0].root_pane.content.surfaces[0].kind, kind)
migrate(path.join(sshBack, 'state.json'), sshAgain)
assert.deepEqual(read(path.join(sshAgain, 'layout.json')).ssh[remote], layout.ssh[remote])
assert.deepEqual(Object.values(read(path.join(sshAgain, 'ssh-ports.json'))), [config.forwards])
assert.equal(read(path.join(sshAgain, 'chat-history.json')).ses_test01[0].body, 'Hello OpenCode')
const roundTripChats = read(path.join(sshAgain, 'chat-history.json'))
assert.equal(roundTripChats.ses_test01[1].stats.elapsed, 90)
assert.equal(roundTripChats[sharedChat][0].body, 'Hello Antigravity')
assert.equal(roundTripChats['gemini/' + sharedChat][0].body, 'Hello Gemini')
launch('ssh')
if (process.platform !== 'win32') {
  const actual = fs.readFileSync(path.join(source, 'scoped.txt'), 'utf8').trimEnd().split('\n')
  assert.deepEqual(actual, ['--id', '234_def', '--tui', ...storage.arguments, source, source, 'unset'])
}
fs.rmSync(profile, { recursive: true, maxRetries: 4 })
for (const bad of [
  { ...storage, environment: { PATH: source } },
  { ...storage, arguments: ['--yolo', source] },
  { ...storage, arguments: ['--config', 'relative'] },
]) {
  scoped(bad)
  assert.throws(() => migrate(snapshot, profile, source), /storage/)
  assert.ok(!fs.existsSync(profile))
}
fs.unlinkSync(path.join(source, 'cline.json'))
for (const bad of ['relative', source, file + '\n']) {
  config.target.config_file = bad
  fs.writeFileSync(snapshot, JSON.stringify(extra))
  assert.throws(() => migrate(snapshot, profile), /SSH config/)
  assert.ok(!fs.existsSync(profile))
}
config.target.config_file = snapshot
fs.writeFileSync(snapshot, JSON.stringify(extra))
for (const bad of ['conv_123', '--command', '__proto__']) {
  db.prepare('UPDATE chats SET native_id=? WHERE agent=?').run(bad, 'Cline')
  assert.throws(() => migrate(snapshot, profile), /Invalid native session/)
  assert.ok(!fs.existsSync(profile))
}
db.prepare("UPDATE chats SET native_id='123_abc' WHERE agent='Cline'").run()
config.forwards[0].remote_port = 0
fs.writeFileSync(snapshot, JSON.stringify(extra))
assert.throws(() => migrate(snapshot, profile), /valid remote port/)
assert.ok(!fs.existsSync(profile))
config.forwards[0].remote_port = 8080
kind.tmux_session = 'flowmux-' + randomUUID()
fs.writeFileSync(snapshot, JSON.stringify(extra))
assert.throws(() => migrate(snapshot, profile), /tmux session/)
assert.ok(!fs.existsSync(profile))
for (const r of [
  { type: 'begin', prompt: 'GTK prompt', images: [image] },
  { type: 'text', id: '1', kind: 'reasoning', text: 'private' },
  { type: 'text', id: '2', kind: 'answer', text: 'GTK ' },
  { type: 'text', id: '2', kind: 'answer', append: true, text: 'response' },
  {
    type: 'prompt',
    id: 'deny',
    title: 'Allow file changes',
    choices: ['Allow once', 'Deny'],
    automatic_choice: 0,
    detail: 'private command',
    questions: [],
  },
  { type: 'resolved', id: 'deny', label: 'Deny' },
  {
    type: 'prompt',
    id: 'a',
    title: 'Allow command',
    choices: ['Allow once', 'Deny'],
    automatic_choice: 0,
    detail: 'private tool',
    questions: [],
  },
  { type: 'resolved', id: 'a', label: 'Allow once' },
  {
    type: 'prompt',
    id: 'q',
    title: 'Question from Codex',
    choices: ['Answer'],
    detail: '',
    questions: [
      { id: 'shell', title: 'Shell', options: [] },
      { id: 'secret', title: 'Token', secret: true, options: [] },
    ],
  },
  { type: 'resolved', id: 'q', label: 'Answer', answers: ['PowerShell', 'private secret'] },
  {
    type: 'prompt',
    id: 'a',
    title: 'Review pending change',
    choices: ['Allow once', 'Deny'],
    detail: 'private data',
    questions: [],
  },
])
  insert.run(chat, JSON.stringify(r))
fs.writeFileSync(snapshot, JSON.stringify(state))
fs.writeFileSync(path.join(source, 'claude.json'), JSON.stringify({ [terminal]: shellSession }))
function originals() {
  return Object.fromEntries(
    fs
      .readdirSync(source, { recursive: true })
      .filter((name) => name !== 'new' && !name.startsWith('new' + path.sep))
      .map((name) => [
        name,
        fs.lstatSync(path.join(source, name)).isFile()
          ? sha(fs.readFileSync(path.join(source, name)))
          : null,
      ]),
  )
}
// A transaction committed to the WAL must appear, and the importer must
// never claim the writer's lock, create a shared-memory file or checkpoint it.
const wal = originals()
const checked = spawnSync(process.execPath, [
  require.resolve('../tools/import-gtk.cjs'), '--check', snapshot, profile, source,
])
assert.equal(checked.status, 0, String(checked.stderr))
assert.match(String(checked.stdout), /recoveries: 1/)
assert.ok(!fs.existsSync(profile))
assert.deepEqual(originals(), wal)
assert.ok(wal['chat-history.sqlite3-wal'])
const importer = require('../tools/desktop-import.cjs')
const args = ['--import-gtk', snapshot, profile, source]
assert.equal(importer.run(args, {
  showMessageBoxSync(options) {
    assert.equal(options.defaultId, 0)
    assert.match(options.detail, /Sessions: 2\nImages: 1 · Recovered documents: 1/)
    assert.ok(!fs.existsSync(profile))
    return 0
  },
}), 2)
assert.ok(!fs.existsSync(profile))
assert.ok(!fs.readdirSync(source).some((name) => name.startsWith('.flowmux-import-')))
assert.deepEqual(originals(), wal)
const copied = path.join(source, 'uncheckpointed')
assert.equal(importer.run(['--import-gtk', snapshot, copied, source], {
  showMessageBoxSync: () => 1,
}), 0)
assert.equal(read(path.join(copied, 'chat-history.json'))[native][1].body, 'GTK response')
fs.rmSync(copied, { recursive: true, force: true })
assert.deepEqual(originals(), wal)
db.close()
const before = originals()
assert.ok(!before['chat-history.sqlite3-wal'])
// A bad draft must roll back an already copied image and leave no partial profile.
fs.writeFileSync(
  path.join(snapshotDir, snapshotName),
  JSON.stringify({ ...JSON.parse(recovery), identityPath: 'wrong' }),
)
assert.throws(() => migrate(snapshot, profile, source), /Mismatched GTK recovery/)
assert.ok(!fs.existsSync(profile))
fs.writeFileSync(path.join(snapshotDir, snapshotName), recovery)
fs.writeFileSync(path.join(imageDir, image + '.png'), Buffer.concat([png, Buffer.of(0)]))
assert.throws(() => migrate(snapshot, profile, source), /digest mismatch/)
assert.ok(!fs.existsSync(profile))
fs.writeFileSync(path.join(imageDir, image + '.png'), png)
// A short backup, a concurrent GTK save and an unsupported schema must
// all leave the destination available for retry. Simulate a writer on a copy.
const copyFile = fs.copyFileSync
const scratch = path.join(source, 'older-state.json')
const intact = originals()
try {
  fs.writeFileSync(scratch, JSON.stringify({ schema_version: 4, workspaces: [{}] }))
  assert.throws(() => migrate(scratch, profile, source), /GTK v5/)
  copyFile(snapshot, scratch)
  fs.copyFileSync = (from, to, flags) => {
    copyFile(from, to, flags)
    if (from === scratch) fs.appendFileSync(scratch, ' ')
  }
  assert.throws(() => migrate(scratch, profile, source), /GTK state changed/)
  fs.copyFileSync = (from, to) => {
    fs.writeFileSync(to, '{')
    throw Object.assign(Error('Disk full during backup'), { code: 'ENOSPC' })
  }
  assert.throws(() => migrate(snapshot, profile, source), { code: 'ENOSPC' })
} finally {
  fs.copyFileSync = copyFile
  fs.rmSync(scratch, { force: true })
}
assert.ok(!fs.existsSync(profile))
assert.deepEqual(originals(), intact)
// A deleted project folder, or a session open in both a terminal and a chat, must
// not block the import. The chat keeps the messages.
{
  const index = path.join(source, 'codex.json')
  const gone = path.join(source, 'deleted-project')
  const moved = structuredClone(state)
  moved.workspaces[0].location.root_dir = gone
  moved.workspaces[0].surfaces[0].root_pane.content.surfaces[0].kind.cwd = gone
  fs.writeFileSync(scratch, JSON.stringify(moved))
  fs.writeFileSync(index, JSON.stringify({ [terminal]: native }))
  try {
    const { warnings } = migrate(scratch, profile, source)
    assert.match(warnings.join('\n'), /Missing folder for workspace GTK: .*deleted-project/)
    assert.match(warnings.join('\n'), /More than one GTK tab uses the codex session/)
    const sessions = Object.values(read(path.join(profile, 'sessions.json')))
    assert.deepEqual(sessions.map((s) => s.surface).sort(), [chat, undefined])
    assert.equal(read(path.join(profile, 'chat-history.json'))[native][0].body, 'GTK prompt')
    assert.equal(read(path.join(profile, 'layout.json')).spaces[0].cwd, gone)
  } finally {
    fs.rmSync(index)
    fs.rmSync(scratch, { force: true })
    fs.rmSync(profile, { recursive: true, force: true, maxRetries: 4 })
  }
}
// Terminate after the private layout was written, before publishing.
const interrupted = spawnSync(process.execPath, ['-e', `
  const fs = require('node:fs')
  const rename = fs.renameSync
  fs.renameSync = (from, to) => {
    rename(from, to)
    if (to.endsWith('layout.json')) process.exit(77)
  }
  require(process.argv[1]).migrate(...process.argv.slice(2))
`, require.resolve('../tools/import-gtk.cjs'), snapshot, profile, source])
assert.equal(interrupted.status, 77, String(interrupted.stderr))
assert.ok(!fs.existsSync(profile))
const leftovers = fs.readdirSync(source).filter((name) => name.startsWith('.flowmux-import-'))
assert.equal(leftovers.length, 1)
assert.deepEqual(migrate(snapshot, profile, source), {
  workspaces: 1,
  sessions: 2,
  images: 1,
  recoveries: 1,
  warnings: [],
})
fs.rmSync(path.join(source, leftovers[0]), { recursive: true })
assert.deepEqual(fs.readdirSync(path.join(profile, 'chat-images')), [image + '.png'])
assert.deepEqual(fs.readdirSync(path.join(profile, 'editor-recovery', workspaceId)), [snapshotName])
assert.throws(() => migrate(snapshot, profile), /new profile/)
assert.deepEqual(originals(), before)
assert.equal(fs.readFileSync(snapshot, 'utf8'), JSON.stringify(state))
const get = (key) => read(path.join(profile, key + '.json'))
assert.equal(get('sessions')[shellSession].surface, undefined)
assert.equal(get('sessions')[native].surface, chat)
function verifyHistory() {
  const saved = get('history')[terminal]
  assert.equal(saved.version, 2)
  assert.ok(saved.text.includes('GTK 한글 & color'))
  assert.ok(saved.text.includes('38;2;0;204;255'))
  assert.ok(saved.text.includes('48;2;56;115;76'))
  assert.ok(saved.text.includes('\x1b[0;9mprevious'))
  assert.doesNotMatch(saved.text, /\x07|<pre>|<font/)
}
verifyHistory()
// Simulate a launch aborted before the host could deliver the initial layout.
require('../profile.cjs').profile(profile, true, {})
verifyHistory()
const initial = get('layout')
const edited = structuredClone(initial)
edited.spaces[0].name = 'Desktop 변경'
edited.spaces[0].name_locked = true
fs.writeFileSync(path.join(profile, 'layout.json'), JSON.stringify(edited))
const exported = exportGtk(profile, back)
assert.equal(exported.recoveries, 1)
assert.equal(exported.images, 1)
assert.throws(() => exportGtk(profile, back), /new GTK export directory/)
const reverted = read(path.join(back, 'state.json'))
assert.equal(reverted.workspaces[0].name, 'Desktop 변경')
assert.equal(reverted.workspaces[0].custom_title, 'Desktop 변경')
assert.equal(reverted.workspaces[0].location.type, 'team')
assert.doesNotMatch(JSON.stringify(reverted), /binding|ignored|secret|\\u001b/)
assert.doesNotMatch(fs.readFileSync(path.join(back,'desktop-transcripts.json'), 'utf8'), /automatic_choice|private command/)
const roundTrip = path.join(profile, 'roundtrip')
migrate(path.join(back,'state.json'), roundTrip)
const restoredRows = read(path.join(roundTrip, 'chat-history.json'))[native]
assert.equal(restoredRows[1].body, 'GTK response')
assert.deepEqual(restoredRows[0].files, [image])
assert.doesNotMatch(JSON.stringify(restoredRows), /automatic_choice|private command|allow_once/)
assert.match(read(path.join(roundTrip, 'history.json'))[terminal], /GTK 한글 & color/)
assert.equal(fs.readFileSync(path.join(roundTrip,'editor-recovery',workspaceId,snapshotName),'utf8'),recovery)
assert.deepEqual(originals(), before)
fs.writeFileSync(path.join(profile, 'layout.json'), JSON.stringify(initial))
assert.doesNotMatch(JSON.stringify(get('layout')), /shell_binding|ignored|secret/)
assert.doesNotMatch(JSON.stringify(get('chat-history')), /private/)
function launch(pass) {
  const result = spawnSync(require('electron'), ['.', '--integration-test'], {
    cwd: path.resolve(__dirname, '..'),
    stdio: 'inherit',
    timeout: 60000,
    windowsHide: true,
    env: {
      ...process.env,
      FLOWMUX_DESKTOP_PROFILE: profile,
      FLOWMUX_DESKTOP_CWD: source,
      FLOWMUX_TEST_IMPORT: pass,
      ...(pass === 'ssh' && process.platform !== 'win32' && {
        PATH: bin + path.delimiter + process.env.PATH,
        CLINE_SESSION_DATA_DIR: 'must-not-inherit',
      }),
    },
  })
  if (result.error) throw result.error
  assert.equal(result.status, 0)
}
for (const pass of ['first', 'reopen']) {
  launch(pass)
  // These passes leave a dirty editor open and exit without confirming Quit.
  // Its recovery survives. The startup snapshot must not be replayed twice.
  assert.equal(fs.existsSync(path.join(profile, 'history.json')), false)
  assert.equal(
    get('chat-history')[native].at(-1).body,
    pass === 'first' ? 'Later response' : 'Continuation received',
  )
  assert.doesNotMatch(JSON.stringify(get('chat-history')), /private|automatic_choice|allow_once/)
  assert.deepEqual(get('chat-history')[native][0].files, [image])
  assert.ok(fs.existsSync(path.join(profile, 'chat-images', image + '.thumb.png')))
  assert.equal(fs.readFileSync(file, 'utf8'), original)
  assert.equal(fs.readFileSync(snapshot, 'utf8'), JSON.stringify(state))
  assert.equal(fs.readFileSync(path.join(snapshotDir, snapshotName), 'utf8'), recovery)
  assert.deepEqual(fs.readFileSync(path.join(imageDir, image + '.png')), png)
  assert.deepEqual(originals(), before)
}
// A new default profile offers the GTK app's own files once.
;(async () => {
  const state = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-gtk-state-'))
  fs.symlinkSync(source, path.join(state, 'flowmux'), 'junction')
  const fresh = fs.mkdtempSync(path.join(os.tmpdir(), 'flowmux-fresh-'))
  const app = { getPath: (name) => (name === 'userData' ? fresh : state) }
  const prompts = []
  const answer = (response) => ({
    showMessageBox: async (options) => (prompts.push(options), { response }),
    showErrorBox: (title, message) => assert.fail(title + ': ' + message),
  })
  const env = { ...process.env }
  process.env.XDG_CONFIG_HOME = path.join(state, 'config')
  const config = path.join(process.env.XDG_CONFIG_HOME, 'flowmux')
  fs.mkdirSync(config, { recursive: true })
  fs.writeFileSync(
    path.join(config, 'options.json'),
    JSON.stringify({ font_size: 15, chat_auto_allow: true, agy_cli_auto_allow: true }),
  )
  process.env.XDG_STATE_HOME = state
  process.env.XDG_DATA_HOME = path.join(state, 'data')
  const agents = path.join(process.env.XDG_DATA_HOME, 'flowmux', 'agent-sessions')
  fs.mkdirSync(agents, { recursive: true })
  fs.copyFileSync(path.join(source, 'claude.json'), path.join(agents, 'claude.json'))
  try {
    if (process.platform !== 'win32') {
      assert.equal(await importer.firstLaunch(app, answer(0)), undefined)
      assert.ok(!fs.existsSync(path.join(fresh, 'layout.json')))
      assert.equal(await importer.firstLaunch(app, answer(1)), undefined, 'asked only once')
      assert.ok(!fs.existsSync(path.join(fresh, 'options.json')))
      assert.ok(!fs.existsSync(path.join(fresh, 'gtk-backup')))
      // The default state and session index can live under different XDG roots.
      const pick = (file) => importer.pickProfile(app, {
        showOpenDialog: async () => ({ filePaths: [file] }),
        showMessageBox: async () => ({ response: 1 }),
      }, { isDestroyed: () => false }, true)
      const local = await pick(path.join(state, 'flowmux', 'state.json'))
      assert.ok(read(path.join(local, 'sessions.json'))[shellSession])
      const backup = await pick(snapshot)
      assert.ok(!read(path.join(backup, 'sessions.json'))[shellSession])

      const marker = path.join(fresh, 'gtk-import-offered')
      fs.rmSync(marker)
      process.env.XDG_DATA_HOME = path.join(state, 'missing')
      await importer.firstLaunch(app, {
        ...answer(1),
        showMessageBox: async ({ detail }) => ({ response: detail.includes('Terminal agent IDs') ? 0 : 1 }),
      })
      assert.ok(!fs.existsSync(path.join(fresh, 'layout.json')), 'cancel after warnings')
      process.env.XDG_DATA_HOME = path.join(state, 'data')

      // A previous profile's index must never be mixed with a new layout.
      fs.rmSync(marker)
      const sessions = path.join(fresh, 'sessions.json')
      fs.writeFileSync(sessions, '{}')
      let failure
      await importer.firstLaunch(app, {
        ...answer(1),
        showErrorBox: (_, message) => (failure = message),
      })
      assert.match(failure, /already contains sessions.json/)
      assert.equal(fs.readFileSync(sessions, 'utf8'), '{}')
      assert.ok(!fs.existsSync(path.join(fresh, 'layout.json')))
      assert.ok(!fs.existsSync(path.join(fresh, 'chat-images')))
      fs.rmSync(sessions)
      fs.rmSync(marker)

      // Fail the last rename after the history and editor drafts have moved.
      const rename = fs.renameSync
      try {
        fs.renameSync = (from, to) => {
          if (to === path.join(fresh, 'layout.json')) throw Error('layout write failed')
          rename(from, to)
        }
        await importer.firstLaunch(app, {
          ...answer(1),
          showErrorBox: (_, message) => (failure = message),
        })
        assert.match(failure, /layout write failed/)
        assert.deepEqual(fs.readdirSync(fresh).sort(), ['gtk-import-offered', 'gtk-profiles'])
      } finally {
        fs.renameSync = rename
      }
      fs.rmSync(marker)
      assert.equal((await importer.firstLaunch(app, answer(1))).sessions, 2)
      assert.ok(read(sessions)[shellSession])
      assert.deepEqual(read(path.join(fresh, 'options.json')), { font_size: 15 })
      assert.deepEqual(fs.readFileSync(path.join(fresh, 'gtk-backup/state.json')),
        fs.readFileSync(path.join(source, 'state.json')))
      assert.ok(fs.existsSync(path.join(fresh, 'layout.json')))
      assert.ok(!fs.readdirSync(fresh).some((name) => name.startsWith('.flowmux-import-')))
      assert.equal(prompts.length, 4)
      assert.ok(prompts.every((p) => p.defaultId === 0 && p.cancelId === 0))
      assert.deepEqual(originals(), before)
      console.log('First launch imported the GTK workspaces once and left them unchanged')
    }
  } finally {
    process.env = env
    fs.rmSync(state, { recursive: true, force: true })
    fs.rmSync(fresh, { recursive: true, force: true })
  }
  if (process.env.FLOWMUX_CAPTURE) console.log('Test profile', profile)
  else fs.rmSync(source, { recursive: true, force: true, maxRetries: 5 })
})().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
