// SPDX-License-Identifier: GPL-3.0-or-later
// Loopback only. Drive the same endpoint as a shell in this throwaway profile.
const assert = require('node:assert/strict')
const { promisify } = require('node:util')
const exec = promisify(require('node:child_process').execFile)
const http = require('node:http')
const path = require('node:path')
const fs = require('node:fs')
const { setTimeout: delay } = require('node:timers/promises')
const html = (
  label,
) => `<!doctype html><html><head><meta charset=utf-8><title>Project ${label}</title><style>
body{background:#fafafa;color:#20232a;font:16px system-ui;padding:26px}button,select,input{font:inherit;border:1px solid #bbb;border-radius:6px;padding:6px;margin:5px 0}button{color:white;background:#235648;padding:8px 24px}label{display:block;margin:12px 0}
</style></head><body><main><h1>Project ${label}</h1>
<label>Title<br><input id=field aria-label=Title></label>
<label>Color <select aria-label=Color><option value=blue>Blue</option><option value=red>Red</option></select></label>
<label><input type=checkbox aria-label=Published> Published</label>
<button>Save</button><p id=status>Draft</p>
<a href="/help">Documentation</a>
<audio aria-label="Audio" controls></audio><p><input type=password aria-label=Secret value="hidden-password"></p><div id=host></div><footer style="margin-top:740px">End of project</footer></main>
<div aria-disabled="true" style="opacity:0"><div id="nested" contenteditable="true" aria-checked="false"></div></div>
<div id="tiny" style="width:0;height:10px"></div>
<script>
window.__flowmuxRefs='page-owned'
document.querySelector('#host').attachShadow({mode:'open'}).innerHTML='<button>Shadow</button>'
field.onkeydown=e=>{if(e.key==='Enter'&&e.isTrusted)document.title='Edited'}
document.querySelector('button').onclick=e=>{
 document.querySelector('#status').textContent=e.isTrusted?'Saved '+field.value:'Rejected'
 e.target.replaceWith(e.target.cloneNode(true))
}
</script></body></html>`
module.exports = async ({ win, post, state, connection, js, count, capture, context, wait, click }) => {
  let pendingPage, stalledScript
  // Electron has no getter for this handler. dialog-ui.cjs calls it directly.
  const site = require('electron').session.fromPartition('persist:flowmux-browser')
  const handle = site.setPermissionRequestHandler
  site.setPermissionRequestHandler = function (handler) {
    site.setPermissionRequestHandler.current = handler
    handle.call(site, handler)
  }
  const server = http.createServer((req, res) => {
    if (req.url === '/fixture-account') {
      const signedIn = req.headers.cookie === 'sid=session-example'
      res.writeHead(signedIn ? 200 : 401, { 'Cache-Control': 'no-store' })
      return res.end(signedIn ? 'signed in' : 'signed out')
    }
    if (req.url === '/frame-script.js') {
      stalledScript = res
      return
    }
    if (req.url === '/frame-loading') {
      res.writeHead(200, { 'Content-Type': 'text/html;charset=utf-8' })
      return res.end(
        '<!doctype html><label>작업 이름 <input value="초안"></label><script src="/frame-script.js"></script>',
      )
    }
    if (req.url === '/post-report') {
      let body = ''
      req.on('data', (data) => (body += data))
      req.on('end', () => {
        res.writeHead(200, { 'Content-Type': 'text/html;charset=utf-8' })
        res.end(html(req.method === 'POST' && body === 'period=August' ? 'August' : 'Invalid'))
      })
      return
    }
    if (req.url === '/pending?value=1') {
      pendingPage = res
      return
    }
    if (req.url === '/report' || req.url === '/partial') {
      res.writeHead(200, {
        'Content-Type': 'application/octet-stream',
        'Content-Disposition': 'attachment; filename="report.txt"',
        'Content-Length': 65536,
      })
      res.write(Buffer.alloc(24576, 'a'))
      if (req.url === '/report') setTimeout(() => res.end(Buffer.alloc(40960, 'b')), 900)
      return
    }
    res.writeHead(200, { 'Content-Type': 'text/html;charset=utf-8' })
    if (req.url === '/during-load')
      return res.end(
        '<!doctype html><title>Ready</title><body><script>document.body.textContent=confirm("Continue loading?")?"Accepted":"Dismissed"</script></body>',
      )
    res.end(html(req.url === '/a' ? 'A' : req.url === '/popup' ? 'Report' : 'B'))
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  try {
    const base = 'http://127.0.0.1:' + server.address().port
    const windows = process.platform === 'win32'
    const cli = process.env.FLOWMUX_TEST_CLI || path.resolve('bin/cli/flowmux.exe')
    const endpoint = windows
      ? connection.control.replace('pipe\\flowmux-', 'pipe\\flowmux-origin-')
      : path.join(path.dirname(connection.control), 'origin')
    const initial = state().spaces[0].root
    const terminal = initial.content.active
    const pid = state().pids[terminal]
    const env = { ...process.env, FLOWMUX_PANE_ID: initial.id, FLOWMUX_SOCKET_PATH: endpoint }
    if (windows) env.FLOWMUX_CLI_TOKEN = connection.token
    const cmd = async (...args) =>
      (
        await exec(cli, ['browser', ...args], { env, windowsHide: true, timeout: 15500 })
      ).stdout.trim()
    const open = async (url) =>
      JSON.parse(await cmd('open', url, '--pane', initial.id, '--json')).browser_pane_opened
    await assert.rejects(open('file:///outside'), /HTTP/i)
    const a = await open(base + '/a')
    assert.equal(a.placement_strategy, 'split_right')
    const p = 'pane:' + a.pane
    await count('.web-pane', 1)
    // The first page of a cold runner can take longer than the 5 s default.
    assert.equal(await cmd('wait', p, '--url', '/a', '--timeout-ms', '15000'), 'true')
    assert.equal(await cmd('wait', p, '--ready-state', 'complete'), 'true')
    assert.equal(await cmd('wait', p, '--selector', '#missing', '--timeout-ms', '120'), 'false')
    assert.equal(await cmd('title', p), 'Project A')
    if (process.env.FLOWMUX_TEST_SITE_TOOLS) {
      const { cookie_import } = JSON.parse(await cmd('diagnose', p))
      assert.equal(cookie_import.supported, false)
      assert.equal(cookie_import.interactive_supported, true)
      assert.match(cookie_import.next_action, /Import cookies for this site/)
      return await require('./site-tools-ui.cjs')({ win, js, count, capture, wait, click, base })
    }
    const view = win.contentView.children.find((v) => v.webContents?.getURL() === base + '/a')
    const waiting = cmd('wait', p, '--js', 'false', '--timeout-ms', '10000').catch((e) => e)
    for (let i = 0; i < 50; i++) {
      if (JSON.parse(await cmd('control', p, 'status')).action_in_progress) break
      await delay(20)
    }
    assert.equal(JSON.parse(await cmd('control', p, 'status')).action_in_progress, true)
    view.webContents.forcefullyCrashRenderer()
    await wait("document.querySelector('.web-pane [role=alert]')?.innerText.includes('Reload')")
    assert.match((await waiting).message, /changed|crash|disposed/i)
    assert.equal(JSON.parse(await cmd('control', p, 'status')).action_in_progress, false)
    assert.equal(state().pids[terminal], pid)
    await assert.rejects(cmd('snapshot', p, '--compact'), /Reload/)
    const crashed = JSON.parse(await cmd('diagnose', p))
    for (const input of [crashed.native_input, crashed.native_text]) {
      assert.equal(input.environment_ready, false)
      assert.equal(input.reason, 'page_crashed')
      assert.match(input.next_action, /Reload/)
    }
    await cmd('reload', p, '--wait')
    await count('.web-pane [role=alert]', 0)
    assert.equal(JSON.parse(await cmd('diagnose', p)).native_input.environment_ready, true)
    assert.equal(await cmd('title', p), 'Project A')
    console.log('Renderer exit released the pending wait and reload restored the same browser tab')
    // Scripts share the page's own world, as in the original browser.
    assert.equal(await cmd('eval', p, 'window.probe = document.title + 1'), 'Project A1')
    assert.equal(await cmd('eval', p, 'window.probe'), 'Project A1')
    assert.equal(await cmd('wait', p, '--js', 'window.probe === "Project A1"'), 'true')
    assert.equal(
      await cmd('wait', p, '--js', 'return () => document.title === "Project A"'),
      'true',
    )
    assert.equal(
      await cmd('wait', p, '--js', 'window.notReady.value', '--timeout-ms', '120'),
      'false',
    )
    const later = 'await new Promise((r) => setTimeout(r, 20)); return [probe, 2]'
    assert.equal(await cmd('eval-async', p, later), 'Project A1,2')
    await assert.rejects(
      cmd('eval-async', p, 'await new Promise(() => {})', '--timeout-ms', '100'),
      /timed out/,
    )
    // A page file chooser waits for the CLI, which may only pick files in its scope.
    const uploads = fs.mkdtempSync(path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'upload-'))
    fs.writeFileSync(path.join(uploads, 'a.txt'), 'a')
    fs.writeFileSync(path.join(uploads, 'b.txt'), 'bb')
    await cmd(
      'eval',
      p,
      `document.querySelector('main').insertAdjacentHTML('beforeend','<input type=file id=upload aria-label=Upload multiple>');
      upload.onchange=()=>document.title='Files '+[...upload.files].map(f=>f.name+':'+f.size).join(',');
      upload.oncancel=()=>document.title='Upload cancelled'`,
    )
    const chooser = async () => {
      const found = await cmd('find', p, '--dense', '--role', 'textbox', '--name', 'Upload')
      const ref = Object.keys(JSON.parse(found).refs)[0]
      await cmd('click', p, ref)
      for (let i = 0; i < 50; i++) {
        const { file_chooser: picker } = JSON.parse(await cmd('file-chooser', p, 'status'))
        if (picker) return picker
        await delay(100)
      }
      throw Error('No file chooser')
    }
    let picker = await chooser()
    assert.equal(picker.multiple, true)
    assert.equal(picker.selection_requires_scope, true)
    const picked = ['a.txt', 'b.txt'].map((name) => path.join(uploads, name))
    await assert.rejects(
      cmd(
        'file-chooser',
        p,
        'select',
        picker.id,
        ...picked,
        '--root',
        path.join(uploads, '..', 'x'),
      ),
    )
    await assert.rejects(
      cmd('file-chooser', p, 'select', picker.id, __filename, '--root', uploads),
      /outside/,
    )
    await cmd('file-chooser', p, 'select', picker.id, ...picked, '--root', uploads)
    const titled = (prefix) =>
      cmd(
        'eval-async',
        p,
        `while (!document.title.startsWith(${JSON.stringify(prefix)}))
          await new Promise((r) => setTimeout(r, 20))
        return document.title`,
      )
    assert.equal(await titled('Files'), 'Files a.txt:1,b.txt:2')
    assert.equal(JSON.parse(await cmd('file-chooser', p, 'status')).file_chooser, null)
    await assert.rejects(cmd('file-chooser', p, 'cancel', picker.id), /stale/)
    picker = await chooser()
    await cmd('file-chooser', p, 'cancel', picker.id)
    assert.equal(await titled('Upload'), 'Upload cancelled')
    picker = await chooser()
    await view.webContents.executeJavaScript("history.replaceState(null, '', '/different-upload')")
    assert.equal(JSON.parse(await cmd('file-chooser', p, 'status')).file_chooser, null)
    await assert.rejects(
      cmd('file-chooser', p, 'select', picker.id, ...picked, '--root', uploads),
      /stale/,
    )
    picker = await chooser()
    await cmd('navigate', p, base + '/a', '--wait')
    assert.equal(JSON.parse(await cmd('file-chooser', p, 'status')).file_chooser, null)
    await assert.rejects(
      cmd('file-chooser', p, 'select', picker.id, ...picked, '--root', uploads),
      /stale/,
    )
    await cmd('eval', p, 'scrollTo(0, 0)')
    console.log('Eval in the page world and scoped file chooser selection and cancel passed')
    const encoder = require('node:child_process').spawnSync('ffmpeg', ['-hide_banner', '-encoders'], {
      windowsHide: true,
    })
    if (String(encoder.stdout).includes('libx264')) {
      const movie = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, '녹화 sample.mp4')
      const recorded = JSON.parse(await cmd('record', p, movie, '--seconds', '1', '--fps', '4'))
      assert.equal(recorded.path, movie)
      assert.ok(recorded.frames >= 2)
      assert.equal(fs.readFileSync(movie).subarray(4, 8).toString(), 'ftyp')
      await exec('ffmpeg', ['-nostdin', '-v', 'error', '-xerror', '-i', movie, '-f', 'null', '-'], {
        windowsHide: true,
        timeout: 10000,
      })
      await assert.rejects(cmd('record', p, movie, '--seconds', '1'), /exists/)
      console.log('Recorded and decoded', recorded.frames, 'frames to MP4')
    } else console.log('Skipped MP4 recording because ffmpeg with libx264 is unavailable')
    await count('.tab.is-active [role=tab][title="Project A"]', 1)
    if (windows)
      await assert.rejects(
        exec(cli, ['browser', 'title', p], {
          env: { ...env, FLOWMUX_CLI_TOKEN: 'wrong' },
          windowsHide: true,
        }),
        /Run inside a Flowmux terminal/,
      )
    if (process.env.FLOWMUX_TEST_RETURN)
      return await require('./popup-return.cjs')({
        win,
        js,
        count,
        capture,
        context,
        base,
        open,
        cmd,
        p,
      })
    if (process.env.FLOWMUX_TEST_FULLSCREEN)
      return await require('./fullscreen-ui.cjs')({ win, js, count, context, base })
    if (process.env.FLOWMUX_TEST_COMPOSITE)
      return await require('./composite-ui.cjs')({
        win,
        js,
        count,
        capture,
        base,
        context,
        cmd,
        pane: a.pane,
      })
    if (process.env.FLOWMUX_TEST_DIALOG)
      return await require('./dialog-ui.cjs')({
        win,
        js,
        count,
        capture,
        base,
        open,
        cmd,
        p,
        releaseScript: () => {
          assert.ok(stalledScript)
          stalledScript.writeHead(200, { 'Content-Type': 'text/javascript; charset=utf-8' })
          stalledScript.end(
            "document.querySelector('input').value=prompt('작업 이름 변경','초안') || '초안'",
          )
        },
      })
    const snap = JSON.parse(
      await cmd(
        'snapshot',
        p,
        '--compact',
        '--viewport',
        '--max-nodes',
        '40',
        '--max-chars',
        '12000',
      ),
    )
    const surface = snap.page.surface_id
    assert.ok(surface && !snap.markdown && !JSON.stringify(snap).includes('hidden-password'))
    const ref = (name) => {
      const entry = Object.entries(snap.refs).find(([, item]) => item.name === name)
      assert.ok(entry, 'Missing ' + name + ': ' + Object.values(snap.refs).map((e) => e.name))
      assert.equal(entry[1].selector, undefined)
      return entry[0]
    }
    const field = ref('Title'),
      save = ref('Save'),
      box = ref('Published')
    assert.equal(await cmd('text', p, ref('Shadow')), 'Shadow')
    assert.equal(await cmd('is-visible', p, field), 'true')
    assert.equal(await cmd('is-enabled', p, save), 'true')
    await cmd('fill', p, field, '한글')
    assert.equal(await cmd('value', p, field), '한글')
    await cmd('select', p, ref('Color'), 'Red')
    assert.equal(await cmd('value', p, ref('Color')), 'red')
    await cmd('check', p, box)
    assert.equal(await cmd('is-checked', p, box), 'true')
    await cmd('uncheck', p, box)
    assert.equal(await cmd('is-checked', p, box), 'false')
    assert.equal(await cmd('attr', p, ref('Documentation'), 'href'), '/help')
    assert.equal(await cmd('count', p, 'main input'), '3')
    assert.ok((await cmd('read', p)).includes('Documentation'))
    assert.ok((await cmd('links', p)).includes('/help'))
    assert.ok((await cmd('options', p, ref('Color'))).includes('Blue'))
    assert.ok((await cmd('query', p, 'a', '--attrs', 'href')).includes('/help'))
    await assert.rejects(cmd('value', p, ref('Secret')), /redacted/i)
    console.log(
      'Browser open, waits, scoped snapshot, shadow DOM, fields, queries and redaction passed',
    )
    const fields = [
      { target: field, action: { fill: '한글' } },
      { target: ref('Color'), action: { select: 'Blue' } },
      { target: box, action: { check: true } },
    ]
    const receipt = JSON.parse(await cmd('form', p, JSON.stringify(fields)))
    assert.equal(receipt.submit_command_sent, false)
    assert.deepEqual(
      receipt.fields.map((r) => r.status),
      ['verified', 'verified', 'verified'],
    )
    await assert.rejects(cmd('form', p, JSON.stringify([fields[0], fields[0]])), /unique/)
    const condition = (c) => cmd('wait', p, '--condition', JSON.stringify(c), '--timeout-ms', '500')
    const stateOf = (target, state) => condition({ Element: { target, expect: { State: state } } })
    assert.equal(await stateOf(save, 'unchecked'), 'false')
    assert.equal(await stateOf(box, 'editable'), 'false')
    assert.equal(await stateOf(field, 'editable'), 'true')
    assert.equal(
      await condition({ ElementState: { selector: 'button', state: 'unchecked' } }),
      'false',
    )
    assert.equal(
      await condition({ ElementState: { selector: '#missing', state: 'hidden' } }),
      'true',
    )
    for (const [selector, state] of [
      ['#nested', 'disabled'],
      ['#nested', 'unchecked'],
      ['#nested', 'hidden'],
      ['#tiny', 'hidden'],
    ])
      assert.equal(await condition({ ElementState: { selector, state } }), 'true')
    assert.equal(
      await condition({ Element: { target: box, expect: { State: 'checked' } } }),
      'true',
    )
    assert.equal(await condition({ Element: { target: field, expect: { Value: '한글' } } }), 'true')
    assert.equal(await condition({ ValueChanged: { selector: '#field' } }), 'false')
    const audio = ref('Audio')
    assert.equal(JSON.parse(await cmd('media', p, audio, 'mute')).muted, true)
    assert.equal(JSON.parse(await cmd('media', p, audio, 'unmute')).muted, false)
    await cmd('pointer', p, 'hover', '60', '46')
    console.log(
      'Verified form fields, typed conditions, unchanged baseline, audio and pointer passed',
    )
    await cmd('focus', p, field)
    await cmd('type', p, ' 입력')
    assert.equal(await cmd('value', p, field), '한글 입력')
    await cmd('press', p, 'Enter')
    assert.equal(await cmd('title', p), 'Edited')
    await cmd('hover', p, save)
    await cmd('click', p, save)
    assert.equal(await cmd('wait', p, '--text', 'Saved 한글 입력'), 'true')
    await assert.rejects(cmd('text', p, save), /stale/i)
    assert.equal(await view.webContents.executeJavaScript('window.__flowmuxRefs'), 'page-owned')
    const snapFile = async (name, ...opts) => {
      const file = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, name + '.png')
      assert.equal(await cmd('screenshot', p, file, ...opts), file)
      const data = fs.readFileSync(file)
      assert.equal(data.readUInt32BE(0), 0x89504e47)
      return [data.readUInt32BE(16), data.readUInt32BE(20)]
    }
    assert.equal(
      await view.webContents.executeJavaScript("document.querySelector('#status').textContent"),
      'Saved 한글 입력',
    )
    const viewport = await snapFile('automated-page')
    const fieldClip = await snapFile('automated-field', '--element', field)
    const full = await snapFile('automated-full', '--full-page')
    assert.ok(fieldClip[0] < viewport[0] && fieldClip[1] < viewport[1] && full[1] > viewport[1])
    await assert.rejects(snapFile('automated-page'), /EEXIST/)
    // The screenshot reuses the file chooser's protocol session and keeps it.
    assert.equal(view.webContents.debugger.isAttached(), true)
    assert.equal(view.webContents.getBackgroundThrottling(), true)
    console.log('Viewport, field and full page PNG dimensions:', viewport, fieldClip, full)
    // Verify the actual PTY receives the CLI endpoint and can read the page.
    const run = windows ? 'flowmux' : "'" + cli.replaceAll("'", "'\\''") + "'"
    const jsonSteps = "'" + JSON.stringify([['title'], ['is-visible', field]]) + "'"
    const pipe = windows ? jsonSteps : 'echo ' + jsonSteps
    const data = pipe + ' | ' + run + ' browser run ' + p + ' -\r'
    await js('window.flowmux.send(' + JSON.stringify({ op: 'input', id: terminal, data }) + ')')
    let screen = ''
    for (let i = 0; i < 35 && !screen.includes('Edited'); i++) {
      await new Promise((resolve) => setTimeout(resolve, 110))
      screen = (
        await exec(cli, ['read-screen', initial.id], { env, windowsHide: true, timeout: 5000 })
      ).stdout
    }
    assert.match(screen, /Edited/)
    assert.match(screen.replace(/\s/g, ''), /"completed":2/)
    if (process.env.FLOWMUX_CAPTURE) {
      await context('.screen')
      await count('dialog.menu', 1)
      await count('.page-underlay', 1)
      await capture('browser-cli')
      await js("document.querySelector('dialog.menu').dispatchEvent(new Event('cancel'))")
      await count('dialog', 0)
      await count('.page-underlay', 0)
    }
    // A native page takes drops itself, so dragging any tab covers it before the pointer arrives.
    const visible = async (expected) => {
      for (let i = 0; i < 50 && view.getVisible() !== expected; i++) await delay(20)
      assert.equal(view.getVisible(), expected)
    }
    const drag = (type) =>
      js(
        "void document.querySelector('.tab button').dispatchEvent(new DragEvent('" +
          type +
          "',{bubbles:true,dataTransfer:new DataTransfer()}))",
      )
    await visible(true)
    await drag('dragstart')
    await visible(false)
    await drag('dragend')
    await visible(true)
    const status = async () => JSON.parse(await cmd('control', p, 'status'))
    const task = JSON.parse(await cmd('control', p, 'start'))
    assert.equal(task.surface_id, surface)
    assert.equal(task.state, 'running')
    const owned = (...args) => cmd('--surface', surface, '--task', task.task_id, ...args)
    const clickTask = async (selector) => {
      await count(selector + ':not(:disabled)', 1)
      await js('document.querySelector(' + JSON.stringify(selector) + ').click()')
    }
    await count('.browser-task-bar.running', 1)
    await assert.rejects(cmd('snapshot', p), /control/i)
    await assert.rejects(cmd('wait', p, '--js', 'window.unowned = true'), /control/i)
    await assert.rejects(cmd('fill', p, field, 'discard'), /control/i)
    await assert.rejects(cmd('control', p, 'finish'), /owning/i)
    assert.equal(await cmd('value', p, field), '한글 입력')
    const meta = JSON.parse(await owned('task', p, '--name', 'Project A', '--step', 'Edit title'))
    assert.equal(meta.details.step, 'Edit title')
    await assert.rejects(owned('task', p, '--name', 'a'.repeat(501)), /500/)
    const changed = JSON.parse(
      await owned(
        'fill',
        p,
        field,
        '초안 검토',
        '--receipt',
        '--expect',
        JSON.stringify({ ValueChanged: { selector: '#field' } }),
      ),
    )
    assert.equal(changed.status, 'outcome_confirmed')
    assert.equal(changed.outcome_met, true)
    assert.equal(changed.automatic_retry, false)
    assert.equal(changed.control.results, undefined)
    assert.equal(changed.control.action_in_progress, false)
    const read = JSON.parse(await cmd('title', p, '--receipt'))
    assert.equal(read.status, 'action_returned')
    assert.equal(read.value, 'Edited')
    assert.equal(read.side_effects_possible, false)
    const missed = JSON.parse(
      await owned(
        'focus',
        p,
        field,
        '--receipt',
        '--expect-text',
        'absent',
        '--outcome-timeout-ms',
        '90',
      ),
    )
    assert.equal(missed.status, 'outcome_unknown')
    assert.equal(missed.outcome_met, false)
    await owned(
      'task',
      p,
      '--waiting',
      'Review title',
      '--user-action',
      'Check the title, then choose Continue.',
    )
    await owned('control', p, 'handoff')
    await count('.browser-task-bar.user_needed', 1)
    await assert.rejects(owned('fill', p, field, 'discard'), /control/i)
    await assert.rejects(owned('wait', p, '--js', 'true'), /control/i)
    await assert.rejects(owned('control', p, 'resume'))
    await clickTask('.browser-task-bar [aria-expanded]')
    await count('.browser-detail', 1)
    await count('.browser-result', 3)
    assert.match(await js("document.querySelector('.browser-detail').innerText"), /Check the title/)
    const diagnosis = JSON.parse(await owned('diagnose', p))
    assert.equal(diagnosis.control.state, 'user_needed')
    assert.equal(diagnosis.native_input.environment_ready, true)
    assert.ok(diagnosis.observation.document_generation > 0)
    const body = await js("document.querySelector('.browser-body').getBoundingClientRect().height")
    const page = await js("document.querySelector('.web-content').getBoundingClientRect().height")
    assert.ok(Math.abs(page / body - 0.6) < 0.01)
    if (process.env.FLOWMUX_CAPTURE) {
      await new Promise((resolve) => setTimeout(resolve, 350))
      assert.equal(view.getBounds().height, Math.round(page))
      await context('.screen')
      await count('dialog.menu', 1)
      await count('.page-underlay', 1)
      await capture('browser-task')
      await js("document.querySelector('dialog.menu').dispatchEvent(new Event('cancel'))")
      await count('dialog', 0)
      await count('.page-underlay', 0)
    }
    await clickTask('.pane:has(.web-pane) [aria-label="Maximize pane"]')
    await count('.zoom-badge', 1)
    const showDetails = async () => {
      if (!(await js("!!document.querySelector('.browser-detail')")))
        await clickTask('.browser-task-bar [aria-expanded]')
      await count('.browser-detail', 1)
    }
    await showDetails()
    const detailWidth = await js(
      "document.querySelector('.browser-detail').getBoundingClientRect().width",
    )
    assert.equal(detailWidth, 320)
    await new Promise((resolve) => setTimeout(resolve, 350))
    const right = await js("document.querySelector('.browser-detail').getBoundingClientRect().left")
    assert.equal(view.getBounds().x + view.getBounds().width, Math.round(right))
    if (process.env.FLOWMUX_CAPTURE) {
      await context('.tab.is-active')
      await count('dialog.menu', 1)
      await count('.page-underlay', 1)
      await capture('browser-task-wide')
      await js("document.querySelector('dialog.menu').dispatchEvent(new Event('cancel'))")
      await count('dialog', 0)
      await count('.page-underlay', 0)
    }
    await clickTask('.pane:has(.web-pane) [aria-label="Restore pane"]')
    await count('.zoom-badge', 0)
    await showDetails()
    await clickTask('.browser-task-bar .browser-primary')
    await count('.browser-task-bar.running', 1)
    await clickTask('.browser-task-bar [aria-expanded]')
    await count('.browser-detail', 0)
    assert.equal(await owned('value', p, field), '초안 검토')
    const pending = owned(
      'fill',
      p,
      field,
      '검토 완료',
      '--receipt',
      '--expect-text',
      'absent',
      '--outcome-timeout-ms',
      '8000',
    )
    await count('.browser-task-bar [aria-expanded]:disabled', 1)
    assert.equal((await status()).action_in_progress, true)
    await assert.rejects(owned('control', p, 'finish'), /running/i)
    await assert.rejects(owned('fill', p, field, 'discard'), /in progress/i)
    await clickTask('.browser-task-bar .browser-primary')
    await count('.browser-task-bar.paused', 1)
    const cancelled = JSON.parse(await pending)
    assert.equal(cancelled.status, 'control_changed')
    assert.equal(cancelled.automatic_retry, false)
    assert.equal(await cmd('value', p, field), '검토 완료')
    await clickTask('.browser-stop')
    await count('.browser-task-bar.stopped', 1)
    await assert.rejects(cmd('control', p, 'start'), /already/i)
    await clickTask('.browser-task-bar [aria-expanded]')
    await clickTask('.clear-task')
    await count('.browser-task-bar', 0)
    assert.equal((await status()).state, 'unmanaged')
    await assert.rejects(owned('snapshot', p), /control/i)
    const other = JSON.parse(await cmd('control', p, 'start'))
    assert.notEqual(other.task_id, task.task_id)
    assert.equal(other.results.length, 0)
    const batch = async (steps, ...flags) =>
      JSON.parse(await cmd(...flags, 'run', p, JSON.stringify(steps)))
    const pin = ['--surface', surface, '--task', other.task_id]
    await assert.rejects(batch([['fill', field, 'discard'], ['unknown-command']], ...pin))
    await assert.rejects(batch(Array(21).fill(['title']), ...pin))
    await assert.rejects(batch([['title', '--surface', surface]], ...pin))
    assert.equal(await cmd('value', p, field), '검토 완료')
    const sequence = await batch(
      [
        ['fill', field, '일괄 확인'],
        ['value', field],
        ['wait', '--selector', '#missing', '--timeout-ms', '120'],
        ['fill', field, 'discard'],
      ],
      ...pin,
    )
    assert.equal(sequence.completed, 2)
    assert.equal(sequence.automatic_retry, false)
    assert.deepEqual(sequence.stopped, { index: 2, reason: 'condition_not_met' })
    assert.deepEqual(
      sequence.steps.map((s) => s.status),
      ['ok', 'ok', 'not_met', 'not_run'],
    )
    assert.ok(sequence.steps[0].receipt)
    assert.equal(sequence.steps[1].result, '일괄 확인')
    assert.equal(await cmd('value', p, field), '일괄 확인')
    const failure = await batch([['value', ref('Secret')], ['title']], ...pin)
    assert.equal(failure.steps[0].status, 'failed')
    assert.equal(failure.stopped.reason, 'error')
    assert.equal(failure.steps[1].status, 'not_run')
    const destination = path.join(fs.realpathSync(process.env.FLOWMUX_DESKTOP_PROFILE), 'downloads')
    fs.mkdirSync(destination)
    const existing = path.join(destination, 'report.txt')
    fs.writeFileSync(existing, 'existing')
    const download = async (...args) => JSON.parse(await cmd(...pin, 'download', p, ...args))
    const list = async () => JSON.parse(await cmd('download', p, 'list'))
    const complete = (id) => ({ DownloadComplete: { id } })
    await assert.rejects(cmd('download', p, 'directory', destination), /control/i)
    await assert.rejects(download('directory', existing), /existing directory/i)
    assert.equal((await download('directory', destination)).directory, fs.realpathSync(destination))
    assert.deepEqual((await list()).downloads, [])
    await assert.rejects(condition(complete(99)), /not found/i)
    view.webContents.downloadURL(base + '/report')
    const awaitDownload = async (id, match) => {
      for (let n = 0; n < 50; n++) {
        const row = (await list()).downloads.find((row) => row.id === id)
        if (row && match(row)) return row
        await new Promise((resolve) => setTimeout(resolve, 60))
      }
      throw Error('Unexpected download status: ' + JSON.stringify(await list()))
    }
    await awaitDownload(1, () => true)
    const completed = JSON.parse(
      await cmd('download', p, 'list', '--receipt', '--expect', JSON.stringify(complete(1))),
    )
    assert.equal(completed.status, 'outcome_confirmed')
    assert.equal(completed.side_effects_possible, false)
    assert.equal(await condition(complete(1)), 'true')
    const saved = (await list()).downloads[0]
    assert.equal(saved.path, path.join(destination, 'report (1).txt'))
    assert.equal(saved.state, 'complete')
    assert.equal(fs.readFileSync(saved.path, 'utf8'), 'a'.repeat(24576) + 'b'.repeat(40960))
    assert.equal(fs.readFileSync(existing, 'utf8'), 'existing')
    await assert.rejects(download('cancel', '1'), /no longer/i)
    view.webContents.downloadURL(base + '/partial')
    await awaitDownload(2, (row) => row.state === 'in_progress' && row.progress === 0.375)
    assert.equal(await condition(complete(2)), 'false')
    assert.equal((await list()).downloads[1].path, path.join(destination, 'report (2).txt'))
    await assert.rejects(cmd('download', p, 'cancel', '2'), /control/i)
    await clickTask('.pane:has(.web-pane) [aria-label="Maximize pane"]')
    await count('.zoom-badge', 1)
    await showDetails()
    await count('.browser-result .row button', 2)
    await clickTask('.web-pane [aria-label^="Downloads"]')
    await count('.download-row', 2)
    await count('.download-file[title="report (2).txt"]:disabled', 1)
    await count('.download-file[title="report (1).txt"]:not(:disabled)', 1)
    await count('.page-underlay', 1)
    await capture('browser-download')
    await download('cancel', '2')
    await awaitDownload(2, (row) => row.state === 'cancelled')
    await assert.rejects(condition(complete(2)), /cancelled/i)
    await count('.download-file small', 2)
    assert.match(await js("document.querySelector('.download-list').innerText"), /Cancelled/)
    await js("document.querySelector('dialog').dispatchEvent(new Event('cancel'))")
    await count('dialog', 0)
    await count('.page-underlay', 0)
    await clickTask('.pane:has(.web-pane) [aria-label="Restore pane"]')
    await count('.zoom-badge', 0)
    if (await js("!!document.querySelector('.browser-detail')"))
      await clickTask('.browser-task-bar [aria-expanded]')
    assert.deepEqual(fs.readdirSync(destination).sort(), ['report (1).txt', 'report.txt'])
    console.log(
      'Per-tab download folder, no overwrite, list, UI, task ownership, wait, receipt and cancellation passed',
    )
    await cmd('--task', other.task_id, 'control', p, 'finish')
    await count('.browser-task-bar.completed', 1)
    await clickTask('.browser-task-bar [aria-expanded]')
    await clickTask('.clear-task')
    await count('.browser-task-bar', 0)
    console.log(
      'Task ownership, handoff, confirmed and expired receipts, UI pause during a wait, stop, finish and clear passed',
    )
    const moved = JSON.parse(await cmd('scroll', p, '--pages', '0.5'))
    assert.equal(moved.moved, true)
    await cmd('scroll', p, '--pages', '-1')
    const fresh = JSON.parse(
      await cmd('find', p, '--dense', '--role', 'button', '--name', 'Save', '--exact'),
    )
    assert.equal(Object.keys(fresh.refs).length, 1)
    await assert.rejects(cmd('value', p, field), /stale/i)
    const b = await open(base + '/b')
    assert.equal(b.placement_strategy, 'reuse_right_sibling')
    assert.equal(b.pane, a.pane)
    await count('.tab', 3)
    assert.equal(await cmd('wait', p, '--url', '/b'), 'true')
    assert.equal(await cmd('title', p), 'Project B')
    assert.deepEqual((await list()).downloads, [])
    assert.notEqual((await list()).directory, destination)
    assert.equal((await download('list')).downloads.length, 2)
    assert.equal(await cmd('--surface', surface, 'title', p), 'Edited')
    await assert.rejects(cmd('--surface', surface, 'title', initial.id))
    await assert.rejects(cmd('--surface', terminal, 'title', p))
    const old = Object.keys(fresh.refs)[0]
    await assert.rejects(cmd('text', p, old), /stale/i)
    assert.equal(await cmd('--surface', surface, 'text', p, old), 'Save')
    // A poll pinned to the background tab must not monopolize native input.
    const saveB = JSON.parse(await cmd('find', p, '--dense', '--role', 'button', '--name', 'Save'))
    const background = (...args) => cmd('--surface', surface, ...args)
    const interrupted = assert.rejects(
      background('wait', p, '--js', 'false', '--timeout-ms', '10000'),
      /changed|closed/i,
    )
    for (let i = 0; i < 50; i++) {
      if (JSON.parse(await background('control', p, 'status')).action_in_progress) break
      await delay(20)
    }
    assert.equal(JSON.parse(await background('control', p, 'status')).action_in_progress, true)
    await cmd('click', p, Object.keys(saveB.refs)[0])
    assert.equal(await cmd('eval', p, 'document.getElementById("status").innerText'), 'Saved')
    await js('window.flowmux.send(' + JSON.stringify({ op: 'close', id: surface }) + ')')
    await interrupted
    await count('.tab', 2)
    await assert.rejects(cmd('--surface', surface, 'title', p))
    assert.equal(await cmd('title', p), 'Project B')
    const beforeNav = JSON.parse(await cmd('snapshot', p, '--interactive'))
    const ready = JSON.parse(await cmd('navigate', p, base + '/a', '--wait'))
    assert.equal(ready.loaded, true)
    assert.equal(ready.title, 'Project A')
    await assert.rejects(cmd('text', p, Object.keys(beforeNav.refs)[0]), /stale/i)
    const back = JSON.parse(await cmd('back', p, '--wait'))
    assert.equal(back.loaded, true)
    assert.equal(back.title, 'Project B')
    // History moves report whether there was an entry, as in the GTK app.
    assert.equal(await cmd('forward', p), 'true')
    await cmd('wait', p, '--url', '/a')
    const navigation = await batch([
      ['navigate', base + '/a', '--wait'],
      ['title'],
      ['snapshot', '--compact'],
      ['navigate', base + '/b'],
      ['title'],
    ])
    assert.equal(navigation.completed, 4)
    assert.equal(navigation.steps[1].result, 'Project A')
    assert.ok(navigation.steps[2].result.refs)
    assert.equal(navigation.steps[2].result.markdown, undefined)
    assert.deepEqual(navigation.stopped, { index: 3, reason: 'navigation_started' })
    assert.equal(navigation.steps[4].status, 'not_run')
    assert.equal(await cmd('wait', p, '--url', '/b'), 'true')
    console.log(
      'Browser run preflight, task binding, receipts, unmet conditions, errors and navigation stops passed',
    )
    const parent = win.contentView.children.find(
      (v) => v.webContents?.getURL() === base + '/b',
    ).webContents
    const parentId = JSON.parse(await cmd('snapshot', p, '--compact')).page.surface_id
    assert.equal(await parent.executeJavaScript("window.open('/unsolicited') === null"), true)
    await parent.executeJavaScript(`{
      const button = document.createElement('button')
      button.textContent='Open report'
      button.onclick=()=>{window.report=window.open('/popup','report-window')}
      document.querySelector('main').prepend(button)
      window.onmessage=e=>{if(e.origin===location.origin)window.reply=e.data}
      true
    }`)
    const findPopup = async () =>
      Object.keys(
        JSON.parse(
          await cmd('find', p, '--dense', '--role', 'button', '--name', 'Open report', '--exact'),
        ).refs,
      )[0]
    const url = base + '/popup'
    const reportButton = await findPopup()
    const popupTask = JSON.parse(await cmd('control', p, 'start'))
    const opened = JSON.parse(
      await cmd(
        '--task', popupTask.task_id, 'click',
        p,
        reportButton,
        '--receipt',
        '--expect',
        JSON.stringify({ PopupReady: { url } }),
        '--outcome-timeout-ms',
        '3000',
      ),
    )
    assert.equal(opened.status, 'outcome_confirmed', JSON.stringify(opened))
    const event = opened.events.find((e) => e.kind === 'popup')
    assert.ok(event?.identifier)
    await count('.tab', 3)
    assert.equal(await cmd('url', p), url)
    const child = win.contentView.children.find((v) => v.webContents?.getURL() === url).webContents
    assert.equal(
      await child.executeJavaScript(
        "typeof require + '/' + typeof process + '/' + typeof window.flowmux",
      ),
      'undefined/undefined/undefined',
    )
    assert.equal(
      await child.executeJavaScript(
        "window.opener.postMessage('received',location.origin); !!window.opener",
      ),
      true,
    )
    const popupReady = async (after_sequence) =>
      cmd(
        '--surface',
        parentId,
        'wait',
        p,
        '--condition',
        JSON.stringify({ PopupReady: { url, after_sequence } }),
        '--timeout-ms',
        '140',
      )
    await cmd('--surface', parentId, '--task', popupTask.task_id, 'control', p, 'finish')
    await js("window.flowmux.send({op:'activate',id:" + JSON.stringify(parentId) + "})")
    await count('.browser-task-bar.completed', 1)
    await clickTask('.browser-task-bar [aria-expanded]')
    await clickTask('.related-tab')
    await count('.tab.is-active [role=tab][title="Project Report"]', 1)
    assert.equal(await popupReady(event.sequence - 1), 'true')
    assert.equal(await popupReady(event.sequence), 'false')
    assert.equal(await parent.executeJavaScript('window.reply'), 'received')
    await count('.tab.is-active [role=tab][title="Project Report"]', 1)
    assert.equal(await js('document.title'), 'flowmux - Project Report')
    await context('.pane:has(.web-pane) .tab.is-active')
    await count('dialog.menu', 1)
    await count('.page-underlay', 1)
    assert.deepEqual(
      await js(
        "Array.from(document.querySelectorAll('dialog.menu [role=menuitem]'), el=>el.textContent.trim())",
      ),
      ['Copy URL', 'Move'],
    )
    await capture('browser-popup')
    // Observe the actual copy IPC without modifying the user's OS clipboard.
    const { ipcMain } = require('electron')
    const copy = ipcMain.listeners('desktop:copy')
    const copied = []
    const inspect = (_e, text) => copied.push(text)
    for (const listener of copy) ipcMain.off('desktop:copy', listener)
    try {
      ipcMain.on('desktop:copy', inspect)
      await js("document.querySelector('dialog.menu [role=menuitem]').click()")
      await count('dialog', 0)
      await count('.page-underlay', 0)
      await count('[role=alert]', 1)
      assert.deepEqual(copied, [url])
      await context('.workspace.active')
      await count('dialog.menu', 1)
      await js(
        "Array.from(document.querySelectorAll('dialog.menu [role=menuitem]')).find(b=>b.innerText==='Copy path').click()",
      )
      await count('dialog', 0)
      await count('.page-underlay', 0)
      assert.deepEqual(copied, [url, url])
      console.log('Workspace Copy path matched the current browser URL')
    } finally {
      ipcMain.off('desktop:copy', inspect)
      for (const listener of copy) ipcMain.on('desktop:copy', listener)
    }
    await js(
      'window.flowmux.send(' +
        JSON.stringify({ op: 'rename', id: event.identifier, title: 'My report' }) +
        ')',
    )
    await count('.tab.is-active [role=tab][title="My report"]', 1)
    await child.executeJavaScript("document.title='Renamed by page'")
    await new Promise((resolve) => setTimeout(resolve, 300))
    assert.equal(await cmd('title', p), 'Renamed by page')
    await count('.tab.is-active [role=tab][title="My report"]', 1)
    await js(`window.flowmux.send({op:'rename',id:${JSON.stringify(event.identifier)},title:''})`)
    await count('.tab.is-active [role=tab][title="Renamed by page"]', 1)
    await child.executeJavaScript('setTimeout(()=>window.close(),10);true')
    await count('.tab', 2)
    assert.equal(await cmd('url', p), base + '/b')
    assert.equal(await popupReady(event.sequence - 1), 'false')
    if (!(await js("!!document.querySelector('.browser-detail')"))) await clickTask('.browser-task-bar [aria-expanded]')
    await clickTask('.related-tab')
    await wait("document.body.innerText.includes('related tab is no longer available')")
    await clickTask('.clear-task')
    await count('.browser-task-bar', 0)
    await checkBlankPopup({ win, parent, findPopup, cmd, p, base, count, js, wait, capture, context })
    const stop = await batch([['click', await findPopup()], ['title']])
    assert.equal(stop.stopped?.reason, 'popup_created', JSON.stringify(stop))
    assert.equal(stop.steps[1].status, 'not_run')
    await count('.tab', 3)
    assert.equal(await cmd('wait', p, '--url', '/popup'), 'true')
    console.log(
      'Opener, message, popup tab, closed child, receipt, event bounds, sandbox, unsolicited block and batch stop passed',
    )
    // Hold the response past the profile flush. The live request needs the
    // query, but even the first on-disk snapshot must omit it and the fragment.
    const pendingUrl = base + '/pending?value=1#section'
    const pendingTab = await open(pendingUrl)
    const file = path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'layout.json')
    let savedLayout
    for (let i = 0; i < 100; i++) {
      if (pendingPage && fs.existsSync(file)) {
        savedLayout = fs.readFileSync(file, 'utf8')
        if (savedLayout.includes(base + '/pending')) break
      }
      await new Promise((resolve) => setTimeout(resolve, 50))
    }
    assert.ok(savedLayout?.includes(base + '/pending"'))
    assert.ok(!savedLayout.includes('value=1') && !savedLayout.includes('#section'))
    pendingPage.end(html('Pending'))
    assert.equal(await cmd('wait', 'pane:' + pendingTab.pane, '--url', pendingUrl), 'true')
    await js("window.flowmux.service({op:'options', options:{persist_browser_session:false}})")
    const privateUrl = base + '/private?value=1#section'
    const privateTab = await open(privateUrl)
    assert.equal(await cmd('wait', 'pane:' + privateTab.pane, '--url', privateUrl), 'true')
    assert.equal(await cmd('url', 'pane:' + privateTab.pane), privateUrl)
    // A stalled resource must not let a wait succeed after its deadline or
    // leave a predicate queued to run when Chromium finishes loading.
    await cmd('navigate', p, base + '/frame-loading')
    for (let i = 0; !stalledScript && i < 100; i++) await delay(50)
    assert.ok(stalledScript)
    try {
      const waits = Promise.all([
        cmd('wait', p, '--ready-state', 'complete', '--timeout-ms', '120'),
        cmd('wait', p, '--js', 'window.lateProbe = true', '--timeout-ms', '120'),
      ])
      assert.deepEqual(await Promise.race([waits, delay(3000, null, { ref: false })]), [
        'false',
        'false',
      ])
    } finally {
      stalledScript.end('')
    }
    assert.equal(await cmd('wait', p, '--ready-state', 'complete'), 'true')
    assert.equal(await cmd('eval', p, 'window.lateProbe'), 'undefined')
    const loadingTask = JSON.parse(await cmd('control', p, 'start'))
    const script = cmd(
      '--task',
      loadingTask.task_id,
      'eval-async',
      p,
      'await new Promise(() => {})',
    ).catch((e) => e.message)
    await count('.browser-task-bar [aria-expanded]:disabled', 1)
    await clickTask('.browser-task-bar .browser-primary')
    await count('.browser-task-bar.paused', 1)
    assert.match(
      await Promise.race([script, delay(3000, 'still evaluating', { ref: false })]),
      /target changed/i,
    )
    await clickTask('.browser-task-bar .browser-primary')
    await count('.browser-task-bar.running', 1)
    // Stop must release browser control even while the server withholds the document.
    pendingPage = null
    const loading = cmd(
      '--task',
      loadingTask.task_id,
      'navigate',
      p,
      pendingUrl,
      '--wait',
      '--timeout-ms',
      '12000',
    ).catch((e) => e.message)
    for (let i = 0; !pendingPage && i < 100; i++) await delay(50)
    assert.ok(pendingPage)
    await clickTask('.browser-stop')
    await count('.browser-task-bar.stopped', 1)
    assert.match(
      await Promise.race([loading, delay(3000, 'still waiting', { ref: false })]),
      /target changed/i,
    )
    assert.equal((await status()).action_in_progress, false)
    pendingPage.end(html('Late'))
    await clickTask('.browser-task-bar [aria-expanded]')
    await clickTask('.clear-task')
    await count('.browser-task-bar', 0)
    await checkTerminalLinks({ win, post, terminal, js, wait, count, capture, base, cmd, p })
    assert.equal(state().pids[terminal], pid)
    console.log(
      'Trusted input, invalidated refs, preserved shell, sibling reuse, pinned, closed and foreign targets passed',
    )
  } finally {
    server.closeAllConnections()
    server.close()
  }
}

async function checkTerminalLinks({ win, post, terminal, js, wait, count, capture, base, cmd, p }) {
  const url = base + '/terminal?q=' + 'a'.repeat(120) + '#end'
  const parts = [base + '/docs/', 'terminal/links?query=abc', '&page=12345#heading']
  const split = parts.join('')
  const bytes = Buffer.from(
    '\x1b[2J\x1b[H\x1b]8;;' + base + '/label\x07Open page\x1b]8;;\x07\r\n링크 (' +
      parts.join('\r\n') + ').\r\n' + url,
  )
  post({ id: terminal, bytes, fixture: 'last' })
  await wait('document.documentElement.dataset.rows !== undefined')
  const rowHeight = await js(
    "document.querySelector('.xterm-rows > div')?.offsetHeight || document.querySelector('.xterm-helper-textarea').offsetHeight || 18",
  )
  // The middle of the second row. macOS draws shorter rows than Linux and Windows.
  const point = await js(`(() => {
    const r = document.querySelector('.xterm-screen').getBoundingClientRect()
    return { x: Math.round(r.x + 105), y: Math.round(r.y + ${1.5 * rowHeight}) }
  })()`)
  const mouse = (type, modifiers = []) =>
    win.webContents.sendInputEvent({ type, ...point, modifiers, button: 'left', clickCount: 1 })
  const press = (modifiers) => {
    mouse('mouseDown', modifiers)
    mouse('mouseUp', modifiers)
  }
  const shell = require('electron').shell
  const opened = []
  const original = shell.openExternal
  shell.openExternal = async (url) => opened.push(url)
  try {
    const tabs = await js("document.querySelectorAll('.tab').length")
    mouse('mouseMove')
    await count('.xterm-cursor-pointer', 1)
    if (await js("!!document.querySelector('.xterm-rows')"))
      await wait("document.querySelectorAll('.xterm-rows > div:has(span[style*=underline])').length === 3")
    await capture('terminal-link')
    press([])
    await wait("document.activeElement.matches('.xterm-helper-textarea')")
    await count('.tab', tabs)
    assert.deepEqual(opened, [])
    for (const [index, target] of [split, split, split, url, url].entries()) {
      if (index) point.y += rowHeight
      mouse('mouseMove')
      await count('.xterm-cursor-pointer', 1)
      press(['control', 'shift'])
      for (let i = 0; opened.length <= index && i < 100; i++) await delay(20)
      assert.equal(opened[index], target)
    }
    assert.equal(opened.length, 5)
    await count('.tab', tabs)
    press(['control'])
    await count('.tab', tabs + 1)
    assert.equal(await cmd('wait', p, '--url', url), 'true')
    point.y -= 3 * rowHeight
    mouse('mouseMove')
    press(['control'])
    await count('.tab', tabs + 2)
    assert.equal(await cmd('wait', p, '--url', split), 'true')
    point.x -= 80
    point.y -= 2 * rowHeight
    mouse('mouseMove')
    await count('.xterm-cursor-pointer', 1)
    press(['control'])
    await count('.tab', tabs + 3)
    assert.equal(await cmd('wait', p, '--url', base + '/label'), 'true')
    console.log('Hard and soft wrapped URLs opened intact in both browsers, and OSC 8 labels still opened in the right pane')
  } finally {
    shell.openExternal = original
  }
}

// A site may open a blank reference in a trusted click, populate the document
// itself and only later redirect it to the final report.
async function checkBlankPopup({
  win,
  wait,
  parent,
  findPopup,
  cmd,
  p,
  base,
  count,
  js,
  capture,
  context,
}) {
  const change = (body) =>
    parent.executeJavaScript(
      "document.querySelector('main button').onclick=()=>{" + body + '};true',
    )
  assert.equal(await parent.executeJavaScript("window.open('about:blank')===null"), true)
  for (const target of [
    'about:settings',
    'data:text/plain,not-a-report',
    'http://user:pass@127.0.0.1/',
  ]) {
    await change('window.blocked=window.open(' + JSON.stringify(target) + ')===null')
    await cmd('click', p, await findPopup())
    assert.equal(await parent.executeJavaScript('window.blocked'), true, target)
    await count('.tab', 2)
  }
  await change(
    "window.report=window.open();window.duplicateBlocked=window.open('/duplicate')===null;" +
      "if(report){report.document.write('<!doctype html><title>Monthly report</title><style>body{font:16px system-ui;margin:32px;color:#293752}h1{font-size:24px}</style><h1>Monthly report</h1><p>Prepared in the original tab</p>');report.document.close()}",
  )
  const receipt = JSON.parse(
    await cmd(
      'click',
      p,
      await findPopup(),
      '--receipt',
      '--expect',
      JSON.stringify({ PopupReady: { url: 'about:blank' } }),
      '--outcome-timeout-ms',
      '2500',
    ),
  )
  assert.equal(receipt.status, 'outcome_confirmed', JSON.stringify(receipt))
  const id = receipt.events.find((e) => e.kind === 'popup')?.identifier
  assert.ok(id)
  await count('.tab', 3)
  await count('.blank-page', 0)
  await count('.tab.is-active [role=tab][title="Monthly report"]', 1)
  assert.equal(await parent.executeJavaScript('duplicateBlocked'), true)
  const page = win.contentView.children.find(
    (v) => v.getVisible() && v.webContents?.getTitle() === 'Monthly report',
  )
  assert.ok(page, 'The child document must be visible, without a Flowmux placeholder')
  const wc = page.webContents
  assert.equal(
    await wc.executeJavaScript("typeof require+'/'+typeof process+'/'+typeof window.flowmux"),
    'undefined/undefined/undefined',
  )
  assert.equal(
    await wc.executeJavaScript(
      "window.opener.postMessage('blank-ready', '*');document.querySelector('h1').textContent",
    ),
    'Monthly report',
  )
  assert.equal(await cmd('url', p), 'about:blank')
  assert.equal(await js("document.querySelector('input[aria-label=Address]').value"), '')
  // The native child is not included in the shell's capturePage. Check the
  // actual compositor pixels under a tab menu as well as the page's own DOM.
  wc.setBackgroundThrottling(false)
  wc.invalidate()
  await new Promise((resolve) => setTimeout(resolve, 300))
  await context('.pane:has(.web-pane) .tab.is-active')
  await count('dialog.menu', 1)
  await count('.page-underlay', 1)
  assert.equal(
    await js(`(()=>{
    const src=document.querySelector('.page-underlay')
    const canvas=document.createElement('canvas')
    canvas.width=src.videoWidth||src.width
    canvas.height=src.videoHeight||src.height
    canvas.getContext('2d').drawImage(src,0,0)
    const pixels=canvas.getContext('2d').getImageData(0,0,canvas.width,Math.min(canvas.height,160)).data
    return pixels.some((p,i)=>i%4===0&&p>240)&&pixels.some((p,i)=>i%4===0&&p<95)
  })()`),
    true,
  )
  await capture('browser-blank-popup')
  await js("document.querySelector('dialog.menu').dispatchEvent(new Event('cancel'))")
  await count('dialog', 0)
  await count('.page-underlay', 0)
  assert.ok(page.getVisible())
  assert.equal(await parent.executeJavaScript('window.reply'), 'blank-ready')
  await parent.executeJavaScript("report.location.href='/popup';true")
  assert.equal(await cmd('wait', p, '--url', '/popup'), 'true')
  await count('.tab.is-active [role=tab][title="Project Report"]', 1)
  assert.equal(wc.getURL(), base + '/popup')
  assert.equal(JSON.parse(await cmd('snapshot', p, '--compact')).page.surface_id, id)
  await wc.executeJavaScript('setTimeout(()=>window.close(),10);true')
  await count('.tab', 2)
  assert.equal(await cmd('url', p), base + '/b')
  assert.ok(wc.isDestroyed())
  assert.equal(await parent.executeJavaScript('window.report.closed'), true)
  await change("window.report=window.open('about:blank','deferred-report')")
  await cmd('click', p, await findPopup())
  await count('.tab', 3)
  await count('.blank-page', 0)
  const deferred = win.contentView.children.find(
    (v) =>
      v.getVisible() &&
      v.webContents !== parent &&
      (!v.webContents.getURL() || v.webContents.getURL() === 'about:blank'),
  )
  assert.ok(deferred)
  await parent.executeJavaScript(`{
    const form=document.createElement('form')
    form.method='POST'
    form.action='/post-report'
    form.target='deferred-report'
    form.innerHTML='<input name="period" value="August">'
    document.body.appendChild(form)
    form.submit()
    true
  }`)
  await count('.tab.is-active [role=tab][title="Project August"]', 1)
  assert.equal(deferred.webContents.getURL(), base + '/post-report')
  await count('.tab', 3)
  await parent.executeJavaScript('report.close();true')
  await count('.tab', 2)
  assert.equal(await cmd('url', p), base + '/b')
  await change("window.report=window.open('/popup','report-window')")
  // Right-click menus in the page: link, text field and empty page.
  const contextMenu = require('../context-menu.cjs')
  const rightClick = async (selector) => {
    const before = contextMenu.last()
    const [x, y] = await parent.executeJavaScript(`(()=>{
      getSelection().removeAllRanges()
      if(!${JSON.stringify(selector)})return [innerWidth-12,8]
      const e=document.querySelector(${JSON.stringify(selector)})
      e.scrollIntoView({block:'center'})
      const r=e.getBoundingClientRect()
      return [Math.round(r.x+Math.min(r.width/2,20)),Math.round(r.y+r.height/2)]
    })()`)
    for (const type of ['mouseDown', 'mouseUp'])
      parent.sendInputEvent({ type, x, y, button: 'right', clickCount: 1 })
    for (let i = 0; contextMenu.last() === before; i++) {
      assert.ok(i < 100, 'No context menu for ' + selector)
      await delay(50)
    }
    return contextMenu.last()
  }
  // macOS selects the clicked word, which adds Copy.
  assert.deepEqual((await rightClick('a[href="/help"]')).labels[0], [
    'Open Link in New Tab',
    'Download Linked File',
    'Copy Link Address',
  ])
  const tabs = await js("document.querySelectorAll('.tab').length")
  contextMenu.last().run('Open Link in New Tab')
  await count('.tab', tabs + 1)
  for (
    let i = 0;
    !win.contentView.children.some((v) => v.webContents?.getURL() === base + '/help');
    i++
  ) {
    assert.ok(i < 100, 'The link did not open in a new browser tab')
    await delay(50)
  }
  await js(
    "document.querySelectorAll('.tab')[" +
      tabs +
      '].querySelector(\'[aria-label="Close tab"]\').click()',
  )
  await count('dialog.alert', 1)
  await js(
    "[...document.querySelectorAll('dialog.alert button')].find(b=>b.innerText==='Close').click()",
  )
  await count('.tab', tabs)
  await parent.executeJavaScript("document.querySelector('#field').value='menu text';true")
  assert.deepEqual((await rightClick('#field')).labels, [
    ['Undo', 'Redo'],
    ['Cut', 'Copy', 'Paste', 'Select All'],
    ['Inspect Element'],
  ])
  contextMenu.last().run('Select All')
  await delay(100)
  assert.equal(
    await parent.executeJavaScript(
      "(e=>e.selectionEnd-e.selectionStart)(document.querySelector('#field'))",
    ),
    9,
  )
  assert.deepEqual((await rightClick('')).labels, [
    ['Back', 'Forward', 'Reload'],
    ['Inspect Element'],
  ])
  // Window shortcuts work while the page has focus, as GTK's accelerators do.
  parent.focus()
  for (const type of ['keyDown', 'keyUp'])
    parent.sendInputEvent({ type, keyCode: 'K', modifiers: ['control', 'alt'] })
  await count('.overview', 1)
  await wait("document.querySelector('.overview .mini-browser img')?.naturalWidth > 0")
  await js("document.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true}))")
  await count('.overview', 0)
  console.log('Page right-click menus for links, fields and the page passed')
  console.log(
    'Blank popup, opener, sandbox, document write, menu pixels, one gesture, delayed POST and cleanup passed',
  )
}
