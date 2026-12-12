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
  'extract',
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
  const options = {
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
  }
  const win = new BrowserWindow(options)
  const wc = win.webContents
  if (test)
    wc.on('console-message', (detail) => {
      if (detail.level === 'error') console.error(detail.message)
    })
  // Same-origin blank children share the renderer's live terminal objects.
  // Do not permit URLs, arbitrary frame names, preloads or nested popups.
  const children = new Map()
  const prefix = 'flowmux-workspace-'
  wc.setWindowOpenHandler(({ url, frameName }) => {
    const key = frameName.slice(prefix.length)
    if (
      url !== 'about:blank' ||
      !frameName.startsWith(prefix) ||
      !/^[0-9a-f-]{36}$/.test(key) ||
      children.has(key)
    )
      return { action: 'deny' }
    return {
      action: 'allow',
      overrideBrowserWindowOptions: {
        ...options,
        height: 800,
        show: false,
        webPreferences: {
          contextIsolation: true,
          nodeIntegration: false,
          sandbox: true,
          backgroundThrottling: !test,
        },
      },
    }
  })
  wc.on('did-create-window', (child, { frameName }) => {
    const key = frameName.slice(prefix.length)
    children.set(key, child)
    // The primary JS context owns the PTY parsers even while minimized.
    if (!test) wc.setBackgroundThrottling(false)
    if (test)
      child.webContents.on('console-message', (detail) => {
        if (detail.level === 'error') console.error(detail.message)
      })
    if (process.platform !== 'darwin') child.removeMenu()
    child.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))
    child.webContents.on('will-navigate', (e) => e.preventDefault())
    child.on('close', (e) => {
      if (quitting || win.isDestroyed()) return
      e.preventDefault()
      post({ closeWindow: key })
    })
    child.on('closed', () => {
      const unexpected = children.delete(key)
      if (quitting || win.isDestroyed()) return
      if (!test && !children.size) wc.setBackgroundThrottling(true)
      if (unexpected) post({ lostWindow: key })
    })
  })
  win.on('closed', () => {
    for (const child of children.values()) if (!child.isDestroyed()) child.destroy()
    children.clear()
  })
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
    if (m.op === 'releaseWindow') {
      const child = children.get(m.workspace)
      children.delete(m.workspace)
      child?.destroy()
    } else if (m.op === 'showWindow') {
      if (!test) {
        const target = m.workspace ? children.get(m.workspace) : win
        target?.show()
        target?.focus()
      }
    } else if (m.op === 'quit') {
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
    if (!trusted(e)) return
    const focused = BrowserWindow.getFocusedWindow()
    if (focused && (focused === win || Array.from(children.values()).includes(focused)))
      focused.webContents.paste()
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
