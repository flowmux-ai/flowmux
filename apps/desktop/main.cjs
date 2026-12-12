// SPDX-License-Identifier: GPL-3.0-or-later
const { app, BrowserWindow, ipcMain, clipboard, shell } = require('electron')
const path = require('node:path')
const { execFile } = require('node:child_process')
const { promisify } = require('node:util')
const { connect } = require('./transport.cjs')
const root = path.resolve(process.env.FLOWMUX_DESKTOP_CWD || process.env.INIT_CWD || process.cwd())
const bench = process.argv.includes('--memory-test')
const test = process.argv.includes('--integration-test') || bench
if (test && !process.env.FLOWMUX_DESKTOP_PROFILE)
  throw Error('Use a temporary FLOWMUX_DESKTOP_PROFILE for tests')
if (process.env.FLOWMUX_DESKTOP_PROFILE)
  app.setPath('userData', path.resolve(process.env.FLOWMUX_DESKTOP_PROFILE))
else app.setPath('userData', path.join(app.getPath('appData'), 'flowmux-desktop-preview'))
const actions = new Set([
  'input',
  'resize',
  'ack',
  'new',
  'workspace',
  'activate',
  'select',
  'name',
  'color',
  'move',
  'splitTab',
  'titleSignal',
  'reorder',
  'ratio',
  'split',
  'close',
  'closeWorkspace',
  'closePane',
  'rename',
])
app.whenReady().then(async () => {
  const win = new BrowserWindow({
    width: 1280,
    height: 820,
    minWidth: 600,
    minHeight: 350,
    show: false,
    title: 'Flowmux',
    autoHideMenuBar: true,
    backgroundColor: '#282c34',
    titleBarStyle: 'hidden',
    ...(process.platform === 'darwin'
      ? { trafficLightPosition: { x: 10, y: 12 } }
      : { titleBarOverlay: { color: '#242225', symbolColor: '#eeeef2', height: 38 } }),
    webPreferences: {
      preload: path.join(__dirname, 'preload.cjs'),
      nodeIntegration: false,
      contextIsolation: true,
      sandbox: true,
      backgroundThrottling: !test,
    },
  })
  const wc = win.webContents
  if (test)
    wc.on('console-message', (detail) => {
      if (detail.level === 'error') console.error(detail.message)
    })
  wc.setWindowOpenHandler(() => ({ action: 'deny' }))
  wc.on('will-navigate', (event) => event.preventDefault())
  wc.session.setPermissionRequestHandler((_, __, cb) => cb(false))
  if (process.platform !== 'darwin') win.removeMenu()
  let host,
    quitting = false
  const paths = new Map()
  function collect(p) {
    if (p.kind === 'leaf') {
      for (const t of p.content.surfaces) paths.set(t.id, t.kind.cwd)
    } else {
      collect(p.first)
      collect(p.second)
    }
  }
  function post(event) {
    if (win.isDestroyed()) return
    if (event.spaces) {
      paths.clear()
      for (const w of event.spaces) collect(w.root)
    }
    wc.send('desktop:event', event)
  }
  const trusted = (e) => e.sender === wc && e.senderFrame === wc.mainFrame
  ipcMain.on('desktop:start', (e) => {
    if (!trusted(e) || host) return
    try {
      host = connect(root, post, (code) => {
        host = null
        if (code !== 0 && !quitting)
          post({ error: 'Terminal host stopped. Check the shell and working directory.' })
        else if (!win.isDestroyed()) {
          quitting = true
          win.close()
        }
      })
    } catch (err) {
      post({ error: err.message })
    }
  })
  ipcMain.on('desktop:command', (e, m) => {
    if (!trusted(e) || !m) return
    if (m.op === 'quit') {
      quitting = true
      win.close()
    } else if (m.op === 'reveal' && paths.get(m.id))
      shell.openPath(paths.get(m.id)).then((error) => {
        if (error) post({ error })
      })
    else if (actions.has(m.op)) host?.send(m)
  })
  ipcMain.on('desktop:copy', (e, text) => {
    if (trusted(e) && typeof text === 'string') clipboard.writeText(text)
  })
  ipcMain.on('desktop:paste', (e) => {
    if (trusted(e) && wc.isFocused()) wc.paste()
  })
  ipcMain.handle('desktop:review', async (e, id) => {
    if (!trusted(e) || !paths.has(id)) throw Error('Unknown surface')
    try {
      const { stdout } = await promisify(execFile)(
        'git',
        ['--no-pager', 'diff', '--no-ext-diff', '--no-textconv', '--no-color', 'HEAD', '--'],
        { cwd: paths.get(id), windowsHide: true, maxBuffer: 4 * 1024 * 1024, timeout: 10000 },
      )
      return { diff: stdout }
    } catch (err) {
      return { error: err.message }
    }
  })
  win.on('close', (e) => {
    if (!quitting && host && paths.size && !test) {
      e.preventDefault()
      post({ confirmQuit: true })
      return
    }
    host?.close()
  })
  wc.on('render-process-gone', () => {
    quitting = true
    win.destroy()
    host?.close()
  })
  win.once('ready-to-show', () => {
    if (!test) win.show()
  })
  await win.loadFile(path.join(__dirname, 'index.html'))
  if (test)
    require(bench ? './test/memory.cjs' : './test/live.cjs')(win, paths, post)
      .then(() => {
        quitting = true
        win.close()
      })
      .catch((err) => {
        console.error(err)
        host?.close()
        app.exit(1)
      })
})
app.on('window-all-closed', () => app.quit())
