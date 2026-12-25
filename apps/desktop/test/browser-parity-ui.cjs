// SPDX-License-Identifier: GPL-3.0-or-later
// Run with Electron under an isolated display. No host browser profiles are discovered.
const { app, BrowserWindow } = require('electron')
const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')
const { execFileSync } = require('node:child_process')
const { setTimeout: delay } = require('node:timers/promises')
const imports = require('../browser-import.cjs')
app.on('window-all-closed', () => {})
// Electron otherwise waits on an error dialog that nobody can close in CI.
process.on('uncaughtException', (error) => {
  console.error(error)
  finish(1)
})
let win, server, profile
async function wait(predicate) {
  for (let n = 0; n < 200; n++) {
    if (await predicate()) return
    await delay(50)
  }
  throw Error('Timed out waiting for fixture browser')
}
async function main() {
  profile = await fs.mkdtemp(path.join(os.tmpdir(), 'flowmux-browser-parity-'))
  app.setPath('userData', profile)
  await app.whenReady()
  server = http
    .createServer((_req, res) => {
      res.writeHead(200, { 'Content-Type': 'text/html' })
      res.end(
        '<!doctype html><title>Parity fixture</title><button id="target" style="position:absolute;left:30px;top:30px;width:180px;height:60px">Save fixture</button><input id="secret" type="password" value="fixture-secret"><script>window.clicks=0;target.onclick=()=>clicks++</script>',
      )
    })
    .listen(0, '127.0.0.1')
  await new Promise((r) => server.once('listening', r))
  const url = `http://127.0.0.1:${server.address().port}/?private=fixture#secret`
  win = new BrowserWindow({
    width: 900,
    height: 700,
    webPreferences: { sandbox: true, contextIsolation: true, nodeIntegration: false },
  })
  await win.loadURL('about:blank')
  let feedback
  const pages = require('../browser.cjs')(
    (event) => {
      if ('feedback' in event) feedback = event.feedback
    },
    { options: { persist_browser_session: false } },
    () => {},
    win.webContents,
  )
  const id = '00000000-0000-4000-8000-000000000001'
  const [width, height] = win.getContentSize()
  await pages.call(win, {
    id,
    action: 'bounds',
    bounds: { x: 0, y: 80, width, height: height - 80 },
    url,
  })
  const wc = win.contentView.children[0].webContents
  await wait(() => wc.getTitle() === 'Parity fixture')
  const database = path.join(profile, 'cookies.sqlite')
  execFileSync('python3', [
    '-c',
    `import sqlite3,sys
c=sqlite3.connect(sys.argv[1])
c.executescript("CREATE TABLE moz_cookies(host TEXT,name TEXT,value TEXT,path TEXT,expiry INTEGER,isSecure INTEGER,isHttpOnly INTEGER,sameSite INTEGER,originAttributes TEXT); INSERT INTO moz_cookies VALUES('127.0.0.1','sid','fixture-session','/',0,0,1,2,''),('other.test','other','not-imported','/',0,0,1,1,'');")
c.commit()`,
    database,
  ])
  const source = { browser: 'firefox', name: 'Temporary fixture', database }
  const tab = { generation: 1, view: { webContents: wc } }
  const importer = imports(tab, (q) =>
    q.action === 'discover' ? Promise.resolve({ profiles: [source] }) : imports.helper(q),
  )
  const scope = await importer.begin()
  assert.equal(scope.persistent, false)
  await assert.rejects(importer.apply({ token: scope.token, index: 0 }), /explicitly approve/)
  assert.equal((await wc.session.cookies.get({ name: 'sid' })).length, 0)
  assert.deepEqual(await importer.apply({ token: scope.token, index: 0, consent: true }), {
    count: 1,
    skipped: 0,
  })
  const cookies = await wc.session.cookies.get({ url })
  assert.equal(cookies.length, 1)
  assert.equal(cookies[0].value, 'fixture-session')
  assert.equal(cookies[0].httpOnly, true)
  assert.equal(cookies[0].hostOnly, true)
  assert.equal(cookies[0].sameSite, 'strict')
  assert.equal(await wc.executeJavaScript('document.cookie'), '')
  assert.equal((await wc.session.cookies.get({ name: 'other' })).length, 0)
  assert.equal(
    execFileSync(
      'python3',
      [
        '-c',
        'import sqlite3,sys; print(sqlite3.connect(sys.argv[1]).execute("SELECT count(*) FROM moz_cookies").fetchone()[0])',
        database,
      ],
      { encoding: 'utf8' },
    ).trim(),
    '2',
  )
  console.log(
    'Temporary source imported only the selected host; HttpOnly, SameSite and host-only flags preserved; source untouched',
  )

  await pages.call(win, { id, action: 'pickElement' })
  // Wait for the first compositor frame before dispatching native input.
  await wc.executeJavaScript(
    'new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve(true))))',
  )
  wc.sendInputEvent({ type: 'mouseDown', x: 100, y: 60, button: 'left', clickCount: 1 })
  wc.sendInputEvent({ type: 'mouseUp', x: 100, y: 60, button: 'left', clickCount: 1 })
  await wait(() => feedback?.image || feedback?.error)
  assert.equal(feedback.error, undefined)
  assert.match(feedback.details, /button#target/)
  assert.equal(feedback.details.includes('private=fixture'), false)
  assert.equal(feedback.details.includes('fixture-secret'), false)
  assert.equal(await wc.executeJavaScript('clicks'), 0)
  const body = pages.call(win, {
    id,
    action: 'feedbackPrompt',
    comment: 'Make the save button larger.',
  })
  assert.match(body, /Make the save button larger/)
  const file = body.match(/Screenshot file: (.+)/)[1]
  assert.equal((await fs.readFile(file)).subarray(1, 4).toString(), 'PNG')
  if (process.platform !== 'win32') assert.equal((await fs.stat(file)).mode & 0o777, 0o600)
  await pages.call(win, { id, action: 'cancelFeedback' })
  assert.equal(feedback, null)
  await fs.access(file) // Copied/delivered captures outlive the draft.
  await pages.call(win, { id, action: 'pickElement' })
  await wc.executeJavaScriptInIsolatedWorld(1103, [
    {
      code: `
    window.dispatchEvent(new MouseEvent('click', { clientX: 100, clientY: 60, cancelable: true }));
    document.querySelector('#target').style.left = '80px';
  `,
    },
  ])
  await wait(() => feedback?.error)
  assert.match(feedback.error, /changed/)
  await pages.call(win, { id, action: 'cancelFeedback' })
  await pages.call(win, { id, action: 'pickElement' })
  wc.sendInputEvent({ type: 'keyDown', keyCode: 'Escape' })
  wc.sendInputEvent({ type: 'keyUp', keyCode: 'Escape' })
  await wait(() => feedback === null)
  const stopped = await wc.executeJavaScriptInIsolatedWorld(1103, [
    { code: 'globalThis.__flowmuxFeedback == null' },
  ])
  assert.equal(stopped, true)
  pages.remove(id)
  console.log(
    'Native picker suppresses page clicks, redacts URL queries, captures private PNG, rejects stale geometry, copies request and cleans up on Escape',
  )
}
main().then(
  () => finish(0),
  (error) => {
    console.error(error)
    finish(1)
  },
)
async function finish(code) {
  win?.destroy()
  server?.close()
  if (profile) await fs.rm(profile, { recursive: true, force: true }).catch(() => {})
  app.exit(code)
}
