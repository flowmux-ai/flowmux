// SPDX-License-Identifier: GPL-3.0-or-later
const {
  app,
  BrowserWindow,
  Menu,
  dialog,
  ipcMain,
  clipboard,
  shell,
  screen,
  Notification,
} = require('electron')
const path = require('node:path')
const { protocol, net } = require('electron')
const args = process.argv.slice(process.defaultApp ? 2 : 1)
const appId = 'com.flowmux.App'
const appIcon = path.join(__dirname, 'dist', 'flowmux.png')
app.setName('Flowmux')
if (process.platform === 'linux') {
  app.setDesktopName(appId + '.desktop')
  app.commandLine.appendSwitch('class', appId)
}
if (process.platform === 'win32') app.setAppUserModelId(appId)
if (process.platform === 'darwin') {
  // Finder and the packaged Dock use the signed bundle's ICNS.
  if (!app.isPackaged) app.whenReady().then(() => app.dock?.setIcon(appIcon))
} else {
  // Includes detached windows, the standalone reader and automation windows.
  const windows = process.platform === 'win32'
  const icon = windows ? path.join(__dirname, 'dist', 'flowmux.ico') : appIcon
  app.on('browser-window-created', (_, window) => {
    window.setIcon(icon)
    if (windows && app.isPackaged)
      window.setAppDetails({
        appId,
        appIconPath: process.execPath,
        relaunchCommand: '"' + process.execPath + '"',
        relaunchDisplayName: 'Flowmux',
      })
  })
}
// An opt-in automation process with its own windows and profile, as on GTK.
if (process.env.FLOWMUX_WEBDRIVER_SERVER) {
  require('./webdriver.cjs').run(process.env.FLOWMUX_WEBDRIVER_SERVER)
  return
}
if (['--check-gtk-import', '--import-gtk', '--export-gtk'].includes(args[0])) {
  // Use a disposable Chromium profile. Never forward an import to a running window.
  const fs = require('node:fs')
  const temp = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'flowmux-check-'))
  app.setPath('userData', temp)
  app.whenReady().then(() => {
    let code = 1
    try {
      code = require('./tools/desktop-import.cjs').run(args, dialog)
    } catch (error) {
      console.error(error.message)
      if (args[0] === '--import-gtk') dialog.showErrorBox('GTK import failed', error.message)
    }
    try {
      fs.rmSync(temp, { recursive: true, force: true, maxRetries: 3 })
    } catch (error) {
      console.warn('Could not remove temporary Chromium profile', error.message)
    }
    app.exit(code)
  })
  return
}
const { pathToFileURL } = require('node:url')
protocol.registerSchemesAsPrivileged([
  { scheme: 'flowmux-doc', privileges: { standard: true, secure: true } },
])
const { project, imageData, git } = require('./project.cjs')
const {
  contains: containsPath,
  pruneFileJobs,
  watchFolder,
  watchFile,
  unwatchFolder,
} = require('./file-operations.cjs')
const { profileHost } = require('./daemon.cjs')
const { savedBrowserUrl, read, save } = require('./profile.cjs')
const { maxPromptLength } = require('./steer.cjs')
const contextMenu = require('./context-menu.cjs')
const root = path.resolve(process.env.FLOWMUX_DESKTOP_CWD || process.env.INIT_CWD || process.cwd())
// Reduce the heap retained after bursts of terminal output. Honor explicit V8 flags.
if (!app.commandLine.hasSwitch('js-flags'))
  app.commandLine.appendSwitch('js-flags', '--memory-saver-mode')
const bench = !app.isPackaged && process.argv.includes('--memory-test')
const test = (!app.isPackaged && process.argv.includes('--integration-test')) || bench
const showWindows = !test || process.env.FLOWMUX_TEST_VISIBLE === '1'
// Hidden Team tests can otherwise leave a windowless Dock entry for hours.
if (!showWindows && process.env.FLOWMUX_TEST_TEAM) app.dock?.hide()
if (test && !process.env.FLOWMUX_DESKTOP_PROFILE)
  throw Error('Use a temporary FLOWMUX_DESKTOP_PROFILE for tests')
const reader = args[0] === '--flowmux-md-viewer'
if (reader) {
  // Standalone commands must work while the desktop holds its profile lock.
  const fs = require('node:fs')
  const dir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'fm-md-'))
  app.setPath('userData', dir)
  app.once('quit', () => {
    try {
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 2 })
    } catch (e) {
      console.warn('Could not remove temporary reader profile', e.message)
    }
  })
} else if (process.env.FLOWMUX_DESKTOP_PROFILE)
  app.setPath('userData', path.resolve(process.env.FLOWMUX_DESKTOP_PROFILE))
else {
  // Move the preview profile once. Keep using it while a preview instance
  // still holds it, so the single-instance lock reaches that window.
  const fs = require('node:fs')
  const current = path.join(app.getPath('appData'), 'flowmux-desktop')
  const preview = path.join(app.getPath('appData'), 'flowmux-desktop-preview')
  const held = () => {
    try {
      return !!fs.lstatSync(path.join(preview, 'SingletonLock'))
    } catch {}
  }
  if (!fs.existsSync(current) && fs.existsSync(preview) && !held())
    try {
      fs.renameSync(preview, current)
    } catch {}
  app.setPath('userData', fs.existsSync(current) || !fs.existsSync(preview) ? current : preview)
}
// One writer per profile. Launching the preview again resumes the original
// host instead of reading the same saved layout into a second set of shells.
let stopping
// An interrupted integration run must not report success.
let passed = !test
const primary = reader || app.requestSingleInstanceLock()
if (!primary) {
  passed = true
  app.quit()
}
const userCopies = require('./user-copy.cjs')
const userCopy =
  process.platform !== 'win32' && app.isPackaged && process.env.FLATPAK_ID !== 'com.flowmux.App'
    ? userCopies.userCopy(process.execPath)
    : undefined
function applyUpdate() {
  try {
    return userCopies.apply(userCopy)
  } catch (err) {
    console.error('Could not apply the downloaded update', err.message)
    return false
  }
}
// An update that a crash or a forced logout kept from moving in applies now.
if (primary && !reader && userCopy && applyUpdate()) {
  app.relaunch()
  app.exit(0)
}
// A verified Windows setup that runs once Flowmux really quits, never on Keep running.
let pendingSetup
app.on('will-quit', () => {
  if (!passed) app.exit(1)
  if (primary && !reader && userCopy) applyUpdate()
  if (pendingSetup) {
    const { file, args } = pendingSetup
    pendingSetup = null
    try {
      require('node:child_process').spawn(file, args, { detached: true, stdio: 'ignore' }).unref()
    } catch (err) {
      console.error('Could not start the update', err.message)
    }
  }
})
// GTK's flowmux-md-viewer read Markdown files given on the command line or by
// the file manager. Open them in an editor tab of the running window instead.
function markdownFiles(argv, cwd) {
  return argv
    .filter((arg) => !arg.startsWith('-') && /\.(md|markdown|mdown)$/i.test(arg))
    .flatMap((arg) => {
      try {
        const file = require('node:fs').realpathSync(path.resolve(cwd, arg))
        return require('node:fs').statSync(file).isFile() ? [file] : []
      } catch {
        return []
      }
    })
}
const pendingFiles = markdownFiles(args, process.cwd())
let openFiles = (files) => pendingFiles.push(...files)
app.on('open-file', (e, file) => {
  e.preventDefault()
  openFiles(markdownFiles([file], '/'))
})
app.on('second-instance', (e, argv, cwd) => openFiles(markdownFiles(argv.slice(1), cwd)))
const actions = new Set([
  'background',
  'backgroundWorkspace',
  'surface',
  'directory',
  'launch',
  'cancelTask',
  'reconnectSsh',
  'disconnectSsh',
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
  'agentScreen',
  'forkTerminal',
  'reorder',
  'ratio',
  'split',
  'close',
  'closeWorkspace',
  'closeWorkspaces',
  'closePane',
  'rename',
])
app.whenReady().then(async () => {
  if (!primary) return
  // Keep untrusted Markdown in an opaque frame with access to three static assets only.
  const documents = new Map(
    ['markdown.html', 'dist/markdown-view.js', 'dist/editor/markdown.js'].map((file) => [
      'flowmux-doc://preview/' + file,
      pathToFileURL(path.join(__dirname, file)).href,
    ]),
  )
  protocol.handle('flowmux-doc', (req) => {
    const url = documents.get(req.url)
    return url ? net.fetch(url) : new Response(null, { status: 404 })
  })
  if (reader) {
    try {
      await require('./reader.cjs')(args.slice(1))
    } catch (error) {
      console.error(error.message)
      app.exit(1)
    }
    return
  }
  // Users moving from the GTK app start with an empty profile.
  if (!test && !process.env.FLOWMUX_DESKTOP_PROFILE)
    await require('./tools/desktop-import.cjs').firstLaunch(app, dialog)
  const settings = require('./profile.cjs').profile(app.getPath('userData'), test, screen)
  const isolatedHistory = test ? app.getPath('userData') : undefined
  // Serialize the bounded history reads when a layout reopens many chats at once.
  let workReader = Promise.resolve()
  const agentFile = path.join(app.getPath('userData'), 'terminal-agents.json')
  const historyPanel = require('./session-history.cjs').historyPanels(settings, isolatedHistory)
  const sessionFlow = require('./session-history.cjs').sessionFlow(
    settings,
    agentFile,
    isolatedHistory,
  )
  const history = require('./ssh-history.cjs').sshHistory(
    app.getPath('userData'),
    test ? require('./test/ssh-history-fixture.cjs') : undefined,
    (error) => post({ error }),
  )
  const fallbackShell =
    process.platform === 'win32'
      ? require('./shell.cjs').windowsShell(process.env, root)
      : process.env.FLOWMUX_DESKTOP_SHELL || process.env.SHELL || '/bin/sh'
  function shellPath(value, strict = false) {
    const chosen = value?.default_shell?.trim?.()
    if (!chosen) return fallbackShell
    try {
      const fs = require('node:fs')
      if (
        !path.isAbsolute(chosen) ||
        (process.platform === 'win32' && !/^[a-z]:[\\/].+\.exe$/i.test(chosen)) ||
        !fs.statSync(chosen).isFile()
      )
        throw Error()
      fs.accessSync(chosen, fs.constants.X_OK)
      return chosen
    } catch {
      if (strict) throw Error('Default shell must be an absolute path to an executable file.')
      return fallbackShell
    }
  }
  function applyZoom(target) {
    const factor = Math.max(50, Math.min(200, Number(settings.options.zoom_percent) || 100)) / 100
    if (target.webContents.getZoomFactor() !== factor) target.webContents.setZoomFactor(factor)
    // The window buttons keep their size; center them in the scaled header.
    if (process.platform === 'darwin')
      target.setWindowButtonPosition({ x: 10, y: Math.max(2, Math.round(19 * factor) - 7) })
    else target.setTitleBarOverlay({ height: Math.round(38 * factor) })
  }
  const options = {
    width: 1280,
    height: 820,
    ...settings.bounds,
    minWidth: 600,
    minHeight: 350,
    show: false,
    title: 'Flowmux',
    autoHideMenuBar: true,
    backgroundColor: '#282c34',
    titleBarStyle: 'hidden',
    ...(process.platform === 'darwin'
      ? { trafficLightPosition: { x: 10, y: 12 } }
      : { titleBarOverlay: { color: '#242424', symbolColor: '#eeeef2', height: 38 } }),
    webPreferences: {
      preload: path.join(__dirname, 'preload.cjs'),
      nodeIntegration: false,
      contextIsolation: true,
      sandbox: true,
      backgroundThrottling: !test,
    },
  }
  const win = new BrowserWindow(options)
  // Windows clamps initial bounds to the runner's 1024 x 720 work area.
  if (test) win.setContentSize(1280, 820)
  const wc = win.webContents
  wc.on('context-menu', (_, params) => contextMenu.show(wc, params, { window: win }))
  if (test)
    wc.on('console-message', (detail) => {
      if (detail.level === 'error') console.error(detail.message)
    })
  // Same-origin blank children share the renderer's live terminal objects.
  // Do not permit URLs, arbitrary frame names, preloads or nested popups.
  const children = new Map()
  function recoverWindows() {
    const { fitWindow } = require('./display.cjs')
    const displays = screen.getAllDisplays()
    if (!displays.length) return
    for (const window of [win, ...children.values()]) {
      if (window.isDestroyed() || window.isFullScreen() || window.isMaximized()) continue
      const before = window.getNormalBounds()
      const after = fitWindow(before, displays, screen.getPrimaryDisplay())
      if (after && Object.keys(after).some((key) => before[key] !== after[key]))
        window.setBounds(after)
    }
  }
  // Hidden test and measurement windows have a fixed viewport, even on smaller displays.
  if (showWindows) {
    screen.on('display-removed', recoverWindows)
    screen.on('display-metrics-changed', recoverWindows)
    win.once('closed', () => {
      screen.off('display-removed', recoverWindows)
      screen.off('display-metrics-changed', recoverWindows)
    })
  }
  const notices = new Map()
  let sleeping = false
  function resume() {
    if (win.isDestroyed()) return
    if (sleeping) {
      sleeping = false
      host?.send({ op: 'discardAgents' })
      post({ suspended: false })
      for (const child of children.values()) if (!child.isDestroyed() && !test) child.showInactive()
    }
    if (!test) {
      if (win.isMinimized()) win.restore()
      win.show()
      win.focus()
    }
  }
  app.on('second-instance', (_event, argv) => {
    resume()
    if (argv.includes('--first-screen')) post({ welcome: true })
  })
  app.on('activate', resume)
  app.on('open-file', resume)
  app.on('before-quit', () => {
    if (sleeping) resume()
  })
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
        x: undefined,
        y: undefined,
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
    applyZoom(child)
    // The primary JS context owns the PTY parsers even while minimized.
    if (showWindows) wc.setBackgroundThrottling(false)
    if (test)
      child.webContents.on('console-message', (detail) => {
        if (detail.level === 'error') console.error(detail.message)
      })
    if (process.platform !== 'darwin') child.removeMenu()
    child.webContents.on('context-menu', (_, params) =>
      contextMenu.show(child.webContents, params, { window: child }),
    )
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
      if (showWindows && !test && !children.size) wc.setBackgroundThrottling(true)
      if (unexpected) post({ lostWindow: key })
    })
  })
  win.on('closed', () => {
    for (const child of children.values()) if (!child.isDestroyed()) child.destroy()
    children.clear()
  })
  wc.on('will-navigate', (event) => event.preventDefault())
  // Only the local shell's top frame can enumerate fonts. Browser surfaces
  // use a different partition and continue denying every permission.
  const desktopUrl = pathToFileURL(path.join(__dirname, 'index.html')).href
  wc.session.setPermissionRequestHandler((sender, permission, cb, details) => {
    cb(
      permission === 'local-fonts' &&
        sender === wc &&
        details.isMainFrame &&
        details.requestingUrl === desktopUrl &&
        wc.getURL() === desktopUrl,
    )
  })
  if (process.platform !== 'darwin') win.removeMenu()
  // Electron's default macOS menu reloads the UI on Cmd+R and opens developer
  // tools. Keep only the standard app, edit, fullscreen and window items.
  else
    Menu.setApplicationMenu(
      Menu.buildFromTemplate([
        { role: 'appMenu' },
        { role: 'editMenu' },
        { label: 'View', submenu: [{ role: 'togglefullscreen' }] },
        { role: 'windowMenu' },
      ]),
    )
  let host,
    quitting = false
  const paths = new Map(),
    tabs = new Map()
  let latest,
    firstLayout = true
  const github =
    !test || process.env.FLOWMUX_TEST_GITHUB === 'live'
      ? require('./github.cjs').createGitHub()
      : null
  const urls = new Map()
  // A terminal-only launch needs the shortcut list but no browser services.
  let pages, browserKeys
  function browser() {
    if (!pages) {
      pages = require('./browser.cjs')(post, settings, (m) => host?.send(m), wc)
      pages.shortcuts(browserKeys)
    }
    return pages
  }
  const binding = (id) => 'flowmux-ssh-preview://' + id + '/'
  const { ports, contains } = require('./ssh-ports.cjs')
  const tunnels = ports(
    app.getPath('userData'),
    (id, workspace) => {
      if (!win.isDestroyed()) post({ sshPortsChanged: workspace })
      for (const t of tabs.values()) {
        if (t.kind.initial_url !== binding(id)) continue
        pages?.remove(t.id)
        if (!win.isDestroyed() && !quitting) host?.send({ op: 'close', id: t.id })
      }
    },
    (error) => post({ error }),
    (workspace, id, url) => {
      post({ sshPortsChanged: workspace })
      const w = latest?.spaces.find((w) => w.id === workspace)
      if (w)
        for (const t of tabs.values())
          if (t.kind.initial_url === binding(id) && contains(w.root, t.id))
            browser().resumePreview(t.id, url)
    },
  )
  // Share in-flight requests with the popover. Team only needs Codex and
  // Claude limits, even for a background workspace with the usage bar hidden.
  let limits, teamTimer, lastPlans
  function usage(refresh, coreOnly = false, retry = false) {
    const { planLimits, coreLimits } = require('./plan-limits.cjs')
    const fixture = test && process.env.FLOWMUX_TEST_PLAN_LIMITS
    if (test && !fixture) return null
    if (!limits || refresh || (retry && limits.failed) || Date.now() - limits.started > 60000) {
      const env = fixture
        ? {
            ...process.env,
            PATH: fixture,
            HOME: fixture,
            CLAUDE_CONFIG_DIR: fixture,
            CODEX_HOME: fixture,
            GEMINI_CLI_HOME: fixture,
            XDG_STATE_HOME: fixture,
          }
        : process.env
      const deps = {
        refresh,
        retry,
        ...(fixture && {
          secret: () => undefined,
          secretExists: async () => false,
          request: async () =>
            new Response(
              await require('node:fs/promises').readFile(path.join(fixture, 'claude-usage.json')),
            ),
        }),
      }
      limits = { started: Date.now(), env, deps, core: coreLimits(env, deps) }
    }
    if (coreOnly) return limits.core
    const current = limits
    return (current.value ??= planLimits(current.env, current.deps, current.core).then(data => {
      if (current !== limits && limits.value) return limits.value
      lastPlans = require('./plan-limits.cjs').lastSuccess(lastPlans, data)
      current.failed = lastPlans.retry
      return lastPlans
    }))
  }
  function trackTeamUsage(spaces) {
    if (process.platform === 'win32') return
    if (!spaces.some((w) => w.team)) {
      clearInterval(teamTimer)
      teamTimer = undefined
    } else if (!teamTimer) {
      const collect = () => usage(false, true)
      collect()
      teamTimer = setInterval(collect, 150000)
      teamTimer.unref()
    }
  }
  const paneOf = (id) => {
    const find = (node) =>
      node.kind === 'leaf'
        ? node.content.surfaces.some((t) => t.id === id) && node
        : find(node.first) || find(node.second)
    for (const w of latest?.spaces || []) {
      const pane = find(w.root)
      if (pane) return pane
    }
  }
  // GTK's project commands: listed from the focused terminal's folder, then typed
  // into that terminal, a new tab or a new split. SSH tabs have no local folder.
  const projectFolder = (id) =>
    (process.platform !== 'win32' || latest?.shells?.[id]) &&
    tabs.get(id)?.kind.type === 'terminal' &&
    !latest?.ssh?.[id] &&
    paths.get(id)
  async function runProjectCommand(q) {
    const dir = projectFolder(q.id)
    const commands = dir && require('./project-commands.cjs').load(dir)
    const command = commands && commands.find((c) => c.id === q.command)
    if (!command) throw Error('Project command not found')
    const pane = paneOf(q.id)
    let id = q.id
    if (command.target !== 'focused_pane') {
      const spec = { pane: pane.id }
      if (command.target !== 'new_surface')
        spec.direction = command.target === 'split_down' ? 'horizontal' : 'vertical'
      // A concurrent tab can appear in the layout before our own creation reply.
      id = await ctl.createTerminal(spec)
      if (id?.error) throw Error(id.error.message)
      if (!projectFolder(id) || !latest.pids[id]) throw Error('The command terminal did not open')
    }
    const shell = process.platform === 'win32' ? latest.shells[id] : 'posix'
    const line = require('./project-commands.cjs').shellLine(command, shell)
    const result = await ctl.sendKeys(id, line + '\r')
    if (result?.error) throw Error(result.error.message)
  }
  // `ssh status` reports what the host saw: a new login clears a failure, and
  // OpenSSH exiting with 255 while no SSH tab of the workspace runs is GTK's failed.
  function reportSsh(previous, layout) {
    const ids = (node) =>
      node.kind === 'leaf'
        ? node.content.surfaces.map((t) => t.id)
        : [...ids(node.first), ...ids(node.second)]
    for (const w of layout.spaces) {
      const tabs = ids(w.root).filter((id) => layout.ssh?.[id])
      if (!w.ssh || !tabs.length) continue
      if (tabs.some((id) => layout.pids[id])) {
        if (!tabs.some((id) => previous?.pids?.[id])) ctl.sshState(w.id, null)
      } else if (
        tabs.some((id) => layout.exited?.[id]?.code === 255 && previous?.exited?.[id]?.code !== 255)
      )
        ctl.sshState(w.id, {
          state: 'failed',
          error: 'SSH connection failed or was lost (exit status 255)',
        })
    }
  }
  async function openTab(command) {
    const id = await ctl.openTab(command)
    if (id?.error) throw Error(id.error.message)
    if (!tabs.has(id)) throw Error('The tab closed while opening.')
    return id
  }
  async function openTerminalLink({ id, url, external }) {
    if (tabs.get(id)?.kind.type !== 'terminal') return
    const pane = paneOf(id)
    const address = require('./github-links.cjs').webUrl(url)
    if (!address || pane?.content.active !== id) return
    if (external === true) return shell.openExternal(address)
    const result = await ctl.openTab({
      op: 'browserOpen',
      query: { target_pane: pane.id, direction: 'vertical', url: address },
    })
    if (result.error) throw Error(result.error.message)
  }
  async function openTerminalFile({ id, text, file, external }) {
    if (tabs.get(id)?.kind.type !== 'terminal' || latest.ssh?.[id]) return
    // The foreground shell can change directory or replace a file after hover.
    const cwd = paths.get(id)
    const target = await require('./terminal-files.cjs').terminalFile(cwd, text)
    const pane = paneOf(id)
    if (!target || target !== file || cwd !== paths.get(id) || latest.ssh?.[id] || pane?.content.active !== id) return
    if (external !== true) return openTab({ op: 'surface', pane: pane.id, kind: 'editor', value: target })
    const failure = await shell.openPath(target)
    if (failure) throw Error(failure)
  }
  async function sshPorts(q) {
    const w = latest?.spaces.find((w) => w.id === q.workspace && w.ssh)
    if (!w) throw Error('Unknown SSH workspace')
    if (q.action === 'preview') {
      const url = tunnels.resolve(w.id, q.id)
      const surface = await openTab({
        op: 'surface',
        pane: w.focus,
        kind: 'browser',
        value: binding(q.id),
      })
      return { pane: w.focus, surface, url }
    }
    return tunnels.request(w.id, q)
  }
  let editors
  // A terminal-only session needs neither provider adapters nor the model cache.
  let catalogs, chat, rendererLost = false, attachingChat
  const hostedChat = process.platform !== 'win32' && (!test || process.env.FLOWMUX_TEST_CHAT_HOST === '1')
  const spawnAgent = hostedChat
    ? require('./chat-host.cjs').agentLauncher(app.getPath('userData'), test)
    : test ? require('./test/chat-fixture.cjs') : undefined
  function conversations() {
    if (!chat && hostedChat)
      chat = require('./chat-host.cjs').chatHost(app.getPath('userData'), post, () => settings.options, test)
    return chat ??= require('./chat.cjs').chat(
      post, spawnAgent, () => settings.options, app.getPath('userData'))
  }
  function chatCatalogs() {
    if (!catalogs) {
      const { catalogCache, chatCatalog } = require('./chat-catalog.cjs')
      catalogs = catalogCache((provider, cwd) => chatCatalog(provider, cwd, spawnAgent))
    }
    return catalogs
  }
  const attachments = require('./attachments.cjs').attachments(app.getPath('userData'))
  const preparing = new Map()
  const branching = new Set()
  const skills = require('./skills.cjs').manager(
    app.getPath(test ? 'userData' : 'home'),
    test ? {} : process.env,
  )
  // GTK refreshes the installed Flowmux skills once per newer version.
  if (!test)
    skills
      .refreshInstalled(
        path.join(app.getPath('userData'), 'installed-skill-version'),
        app.getVersion(),
      )
      .catch((e) => console.error('Automatic skill update failed:', e.message))
  const daemon = profileHost(app.getPath('userData'))
  const ctl = require('./control.cjs').control(
    () => latest,
    (m) => host?.send(m),
    post,
    { remote: (...args) => browser().remote(...args) },
    daemon.control,
    daemon.cliToken,
    async (q) => sshPorts(q),
    () => handoff,
    skills.integrations,
    async ({ surface, instance, agent, session_id }) => {
      const kind = tabs.get(surface)?.kind
      if (kind?.type !== 'chat' || (agent != null && agent !== kind.agent) ||
          !(await chat?.matches(surface, instance, kind.agent, session_id)))
        throw Error('No matching live chat session')
      const location = surfaceLocation(surface)
      if (!location || tabs.get(surface)?.kind.agent !== kind.agent) throw Error('Chat closed')
      return location
    },
  )
  process.env.FLOWMUX_DESKTOP_SOCKET = ctl.endpoint
  const handoff =
    process.platform !== 'win32' && (!test || process.env.FLOWMUX_TEST_GTK === '1')
      ? require('./handoff.cjs').monitor({
          binary: require('./transport.cjs').binary(),
          layout: () => latest,
          publish: post,
          list: ctl.listHosted,
          open: ctl.attachHosted,
          visible: () => !sleeping && !win.isDestroyed() && (test || win.isVisible()),
        })
      : null
  if (handoff) win.on('focus', handoff.refresh)
  if (settings.layoutFile) process.env.FLOWMUX_DESKTOP_LAYOUT = settings.layoutFile
  else delete process.env.FLOWMUX_DESKTOP_LAYOUT
  win.once('closed', () => {
    handoff?.close()
    pruneFileJobs(new Map())
    editors?.stop()
    ctl.close()
    require('./verification.cjs').prune(new Set())
    pages?.prune(new Set())
    tunnels.close()
    preparing.clear()
    if (chat?.close) chat.close(rendererLost)
    else chat?.prune(new Set())
  })
  function collect(p, workspaceRoot) {
    if (p.kind === 'leaf') {
      for (const t of p.content.surfaces) {
        const cwd = t.kind.cwd || t.kind.workspace_root || workspaceRoot || paths.get(t.id) || root
        paths.set(t.id, cwd)
        tabs.set(t.id, t)
      }
    } else {
      collect(p.first, workspaceRoot)
      collect(p.second, workspaceRoot)
    }
  }
  function surfaceLocation(id) {
    for (const w of latest?.spaces || []) {
      const stack = [w.root]
      while (stack.length) {
        const node = stack.pop()
        if (!node) continue
        if (node.kind === 'leaf') {
          if (node.content.surfaces.some((t) => t.id === id))
            return { workspace: w.id, pane: node.id, surface: id }
        } else {
          stack.push(node.first, node.second)
        }
      }
    }
    return null
  }
  const observedHooks = new Set()
  // Save non-plan settings with the session. A switch from read-only to Plan
  // must also stay read-only after restart. A confirmation is never saved.
  const turnSettings = new Map()
  const switches = new Map()
  const { otherAgent, switchInput } = require('./agent-switch.cjs')
  function pendingSwitch(id, session) {
    const key = settings.sessionKey(session.provider, session.sessionId)
    const previousChat = { key, end: settings.transcript(key).length }
    switches.set(id, { session, previousChat })
  }
  function undoSwitch(id) {
    const pending = switches.get(id)
    if (!pending) return
    const from = tabs.get(id)?.kind.agent
    const to = pending.session.provider
    // Stop and a lost start acknowledgement can race each other.
    return pending.rollback ??= (async () => {
      if (!from || from === to) return
      await chat?.detach(id).catch(e => post({ error: e.message }))
      if (tabs.has(id)) await openTab({ op: 'chatSwitch', id, from, to })
    })().finally(() => {
      switches.delete(id)
      turnSettings.delete(id)
    })
  }
  const edits = new Map()
  function post(event) {
    if (event.presence && event.sessionId && event.process) observedHooks.add(event.name)
    if (event.created) return ctl.complete(event)
    if (win.isDestroyed()) return
    if (event.signalExit) {
      const id = event.signalExit
      if (quitting || !tabs.has(id)) return
      const signal = Object.entries(require('node:os').constants.signals).find(([, n]) => n === event.signal)
      dialog.showMessageBox(win, {
        type: 'warning',
        message: event.cause === 'oom' ? 'A process in this tab was killed: out of memory'
          : event.cause === 'pressure' ? 'A process in this tab was force-quit while the system was low on memory'
            : 'Terminal stopped unexpectedly',
        detail: (event.command || tabs.get(id).title) + ' · PID ' + event.pid + ' · ' +
          (signal?.[0] || 'Signal ' + event.signal) + '\nKeep this tab to inspect the last output.',
        buttons: ['Keep tab', 'Close tab'], defaultId: 0, cancelId: 0,
      }).then(({ response }) => {
        if (response === 1 && tabs.has(id) && (!latest.pids[id] || latest.pids[id] === event.pid))
          host?.send({ op: 'close', id })
      }).catch(e => console.warn('Terminal exit dialog', e.message))
      return
    }
    const switching = switches.get(event.chat)
    if (switching && event.status && event.status !== 'working') {
      // A new provider can issue a session ID before it rejects authentication.
      // Keep the original binding until a completed exchange has been saved.
      if (event.status === 'done') {
        event.status = 'blocked'
        event.error = switching.error || 'Could not save the new agent session. Check delivery before retrying.'
      }
      undoSwitch(event.chat).catch(e => post({ error: e.message })).finally(() =>
        post({ ...event, name: switching.session.provider, disconnected: true }))
      return
    }
    if (event.reattached) {
      const restored = event.reattached
      const tab = tabs.get(event.chat)
      if (!tab || tab.kind.type !== 'chat') return
      const key = switching?.previousChat.key ||
        (restored.sessionId && settings.sessionKey(tab.kind.agent, restored.sessionId))
      const session = settings.sessions[key]
      const history = session && session.surface === event.chat && session.cwd === tab.kind.cwd
        ? settings.timeline(key) : []
      if (switching) {
        restored.previous = { agent: session.provider, sessionId: session.sessionId, ...session.settings }
        restored.sessionId = undefined
      }
      restored.rows = attachments.restore(event.chat, [...history, restored.prompt,
        ...restored.answers])
    }
    if (event.chat && event.status === 'working' && !event.activity)
      edits.set(event.chat, { key: require('node:crypto').randomUUID(), files: new Map(), pending: new Map(), size: 0 })
    const turn = edits.get(event.chat)
    if (turn && event.work) {
      const row = event.work
      if (row.changes) turn.pending.set(row.id, row.changes)
      const changes = turn.pending.get(row.id)
      if (changes && !row.running) {
        turn.pending.delete(row.id)
        if (!row.failed) {
          row.editKey = turn.key
          for (const { path, diff } of changes) {
            turn.size += diff.length
            if (!diff || turn.size > 1024 * 1024) {
              edits.delete(event.chat)
              break
            }
            if (!turn.files.has(path)) turn.files.set(path, [])
            turn.files.get(path).push(diff)
          }
        }
      }
    }
    if (event.chat && event.sessionId && tabs.has(event.chat)) {
      const t = tabs.get(event.chat)
      if (switching && !event.turn) {
        if (event.outcome) return
        delete event.sessionId
        wc.send('desktop:event', event)
        return
      }
      // Legacy Cline validates its stricter CLI IDs before emitting them.
      if (
        t.kind.type === 'chat' &&
        require('./acp.cjs').validSession(t.kind.agent, event.sessionId, true)
      ) {
        try {
          if (switching && settings.sessions[settings.sessionKey(t.kind.agent, event.sessionId)])
            throw Error('The agent returned an existing session ID.')
          if (switching && event.turn.switched?.plan)
            turnSettings.set(t.id, { plan: true, access: event.turn.switched.access })
          settings.remember(
            {
              surface: t.id,
              ...(switching && { previousChat: switching.previousChat }),
              provider: t.kind.agent,
              cwd: t.kind.cwd,
              sessionId: event.sessionId,
              // A fork stopped before its agent started still needs the fork flags.
              ...(event.outcome && !event.confirmed ? {} : { pendingFork: false }),
              updated: Date.now(),
              ...(turnSettings.has(t.id) ? { settings: turnSettings.get(t.id) } : {}),
            },
            event.turn && { ...event.turn, stats: event.stats },
          )
          if (switching) {
            switches.delete(t.id)
            wc.send('desktop:event', { chat: t.id, sessionId: event.sessionId })
          }
          if (event.outcome) {
            settings.recordOutcome(t.kind.agent, event.sessionId, event.outcome, event.elapsed)
            return
          }
          if (event.turn?.checkpoint || event.turn?.pulls)
            wc.send('desktop:event', {
              chat: t.id,
              checkpoint: event.turn.checkpoint,
              fileSession: event.turn.filesFrom ? event.sessionId : undefined,
              pulls: event.turn.pulls,
            })
        } catch (err) {
          if (switching) switching.error = err.message
          wc.send('desktop:event', { error: 'Cannot save conversation: ' + err.message })
        }
        if (event.turn) return
      }
    }
    if (
      event.browser &&
      tabs.has(event.browser) &&
      event.url &&
      !tabs.get(event.browser).kind.initial_url?.startsWith('flowmux-ssh-preview://') &&
      settings.options.persist_browser_session !== false
    ) {
      const url = savedBrowserUrl(event.url)
      urls.set(event.browser, url)
      tabs.get(event.browser).kind.initial_url = url
      settings.update(latest)
    }
    if (firstLayout && Array.isArray(event.resumedAgents)) {
      // A restored provider draws its own screen. Other tabs still receive
      // their ordinary scrollback, including tabs with stale agent records.
      for (const id of event.resumedAgents) delete settings.history[id]
      return
    }
    if (event.spaces) {
      const restoring = firstLayout && (daemon.resume || settings.layoutFile)
      if (firstLayout) {
        firstLayout = false
        if (daemon.resume) host?.send({ op: 'discardAgents' })
        handoff?.refresh()
        wc.send('desktop:event', {
          history: daemon.resume ? {} : settings.history,
          sessions: Object.values(settings.sessions).filter((s) => s.surface),
        })
        settings.history = {}
        if (daemon.lostHost)
          wc.send('desktop:event', {
            error: 'Previous terminal host stopped. Restored terminals started new processes.',
          })
      }
      history.update(latest, event)
      reportSsh(latest, event)
      latest = event
      trackTeamUsage(event.spaces)
      handoff?.reconcile(event.pids)
      settings.update(event)
      tabs.clear()
      for (const w of event.spaces) collect(w.root, w.cwd)
      tunnels.update(event)
      for (const id of paths.keys()) if (!tabs.has(id)) paths.delete(id)
      pruneFileJobs(paths)
      for (const entry of settings.recover(tabs)) {
        if (!restoring) continue
        const { draftFiles = [], pendingFiles = [] } = entry.recovery
        attachments.restore(entry.chat, [], draftFiles.concat(pendingFiles.flat()))
        wc.send('desktop:event', entry)
      }
      editors?.prune()
      require('./verification.cjs').prune(tabs)
      pages?.prune(tabs)
      for (const id of preparing.keys()) if (!tabs.has(id)) preparing.delete(id)
      for (const id of switches.keys()) if (!tabs.has(id)) switches.delete(id)
      if (restoring) {
        // A crash can leave the host showing the target before its first turn commits.
        for (const s of Object.values(settings.sessions)) {
          const kind = tabs.get(s.surface)?.kind
          if (kind?.type === 'chat' && kind.cwd === s.cwd && kind.agent === otherAgent(s.provider))
            pendingSwitch(s.surface, s)
        }
      }
      if (restoring && hostedChat) {
        attachingChat = conversations().restore(tabs).catch(e => post({ error: e.message }))
      } else chat?.prune(tabs)
      if (restoring && switches.size) {
        attachingChat = Promise.resolve(attachingChat).then(async () => {
          for (const id of switches.keys()) if (!chat?.busy(id)) await undoSwitch(id)
        }).catch(e => post({ error: e.message }))
      }
      for (const id of edits.keys()) if (!tabs.has(id)) edits.delete(id)
      for (const id of turnSettings.keys()) if (!tabs.has(id)) turnSettings.delete(id)
      attachments.prune(tabs)
      for (const id of urls.keys()) if (!tabs.has(id)) urls.delete(id)
      for (const t of tabs.values()) {
        t.kind.cwd = paths.get(t.id)
        // GTK browses the active document's folder. Keep the workspace as the file service boundary.
        const file = t.kind.type === 'editor' && t.kind.session?.active_file
        if (file && path.isAbsolute(file) && containsPath(t.kind.cwd, path.dirname(file)))
          t.kind.fileBrowserRoot = path.dirname(file)
        if (t.kind.type === 'browser') {
          if (restoring) {
            const keep = settings.options.persist_browser_session !== false
            urls.set(t.id, keep ? savedBrowserUrl(t.kind.initial_url) : 'about:blank')
          }
          if (urls.has(t.id)) t.kind.initial_url = urls.get(t.id)
        }
      }
    }
    wc.send('desktop:event', event)
  }
  const trusted = (e) => e.sender === wc && e.senderFrame === wc.mainFrame
  const fixture =
    test && process.env.FLOWMUX_TEST_UPDATES ? require('./test/update-fixture.cjs')() : null
  // Electron's net.fetch cancels redirect: 'manual' and leaves response.url empty on follow.
  const fetchManual = (url, opts) =>
    new Promise((resolve, reject) => {
      const req = net.request({
        url,
        method: opts?.method || 'GET',
        redirect: 'manual',
        credentials: opts?.credentials || 'omit',
        cache: opts?.cache || 'no-store',
      })
      const signal = opts?.signal
      let settled = false
      const done = (fn, value) => {
        if (settled) return
        settled = true
        signal?.removeEventListener('abort', onAbort)
        fn(value)
      }
      const onAbort = () => {
        done(reject, signal.reason || Error('Request aborted'))
        req.abort()
      }
      if (signal?.aborted) return onAbort()
      signal?.addEventListener('abort', onAbort, { once: true })
      req.on('redirect', (status, _method, location) => {
        done(resolve, {
          ok: false,
          status,
          url,
          headers: new Headers(location ? { location } : {}),
        })
        req.abort()
      })
      req.on('response', (res) => {
        const headers = new Headers()
        for (const [key, value] of Object.entries(res.headers || {}))
          headers.set(key, Array.isArray(value) ? value.join(', ') : String(value))
        res.on('data', () => {})
        res.on('end', () =>
          done(resolve, {
            ok: res.statusCode >= 200 && res.statusCode < 300,
            status: res.statusCode,
            url,
            headers,
          }),
        )
      })
      req.on('error', (error) => done(reject, error))
      req.end()
    })
  const fetchRelease = test
    ? fixture?.fetch
    : (url, opts) => (opts?.redirect === 'manual' ? fetchManual(url, opts) : net.fetch(url, opts))
  const flatpak = process.platform === 'linux' && process.env.FLATPAK_ID === 'com.flowmux.App'
  // Copies that the user owns replace themselves when Flowmux quits. The deb is
  // installed right away with the user's password. Both fall back to the system installer.
  const debUpdate = require('./deb-update.cjs')
  const deb = app.isPackaged && debUpdate.available(process.execPath)
  const portable =
    process.platform === 'linux' && !userCopy && !process.execPath.startsWith('/opt/flowmux/')
  const sourceRoot = app.isPackaged ? require('./package.json').sourceRoot : fixture?.sourceRoot
  const publicKey = app.isPackaged && !flatpak && !portable && require('./package.json').updateKey
  // A per-user setup leaves its uninstaller beside the executable. A portable copy has none,
  // so it keeps opening the setup interactively and stays in its own folder.
  const installDir = path.dirname(process.execPath)
  const windowsSetup =
    process.platform === 'win32' && require('node:fs').existsSync(path.join(installDir, 'unins000.exe'))
  // Setup starts only when Flowmux quits. It waits for the host to exit, installs over
  // this copy and starts it again. The usual quit dialog still guards unsaved work:
  // Cancel or Keep running postpone the update to the next full quit.
  function updateWindows(file) {
    pendingSetup = {
      file,
      args: ['/SILENT', '/NORESTART', '/NOCLOSEAPPLICATIONS', '/UPDATE=1', '/DIR=' + installDir],
    }
    setImmediate(() => win.isDestroyed() || win.close())
    return ''
  }
  const installer = publicKey
    ? require('./installer.cjs').installer({
        publicKey,
        running: app.getVersion(),
        directory:
          userCopy && !userCopy.bundle
            ? path.dirname(userCopy.app)
            : require('./downloads.cjs').folder(app),
        fetch: fetchRelease,
        open: (file) => (windowsSetup ? updateWindows(file) : shell.openPath(file)),
        install: userCopy
          ? (file, target) => userCopies.stage(userCopy, file, target)
          : deb &&
            (async (file) => {
              if (!(await debUpdate.install(file))) return false
              userCopies.refreshShims('/usr/bin/flowmuxctl')
            }),
        async choose() {
          const result = await dialog.showOpenDialog(win, {
            title: 'Choose a previous Flowmux Desktop installer with its .sig file alongside',
            properties: ['openFile'],
            filters: [
              {
                name: 'Desktop installer',
                extensions: [{ linux: 'deb', darwin: 'dmg', win32: 'exe' }[process.platform]],
              },
            ],
          })
          return result.filePaths[0]
        },
        async confirm(target, rollback) {
          // This version stays open until the user quits, so ask only before going
          // back to an older version or replacing a copy built from source.
          const inApp = userCopy || deb
          if (inApp && !rollback && !sourceRoot) return true
          const result = await dialog.showMessageBox(win, {
            type: 'question',
            message: (rollback ? 'Roll back to' : 'Download') + ' Flowmux Desktop ' + target + '?',
            detail: windowsSetup
              ? 'Save your work and back up the profile. Flowmux will verify the package signature, then close. Quit when asked: terminals end, then setup installs the update and reopens Flowmux. Cancel or Keep running postpone it to the next quit.'
              : inApp
              ? 'Flowmux will verify the package signature. This version stays open until you quit, and the next launch uses ' + target + '.' +
                (sourceRoot && !rollback ? ' The release replaces this copy built from ' + sourceRoot + '. Your checkout is not changed.' : '')
              : 'Save your work and back up the profile. Flowmux will verify the package signature. Quit all windows before installing. ' +
                (process.platform === 'darwin'
                  ? 'Drag the app into ' + path.resolve(process.execPath, '../../../..') + ' to replace this copy.'
                  : 'On Windows, portable copies stay in their original folders.'),
            buttons: ['Cancel', rollback ? (inApp ? 'Verify and install' : 'Verify and open') : inApp ? 'Update' : 'Download and verify'],
            cancelId: 0,
            defaultId: 0,
          })
          return result.response === 1
        },
      })
    : fixture?.installer
  const updates = require('./updates.cjs').updates({
    running: app.getVersion(),
    fetch: fetchRelease,
    installer,
    sourceRoot,
    async confirmBuild(dir) {
      const result = await dialog.showMessageBox(win, {
        type: 'warning', message: 'Run ./install.sh from this checkout?',
        detail: dir + '\n\nThis builds and installs the code currently on disk, including local modifications. Only continue if you trust this directory. No branch will be changed.',
        buttons: ['Cancel', 'Build and install'], cancelId: 0, defaultId: 0,
      })
      return result.response === 1
    },
    open: test ? fixture?.open : (url) => shell.openExternal(url),
    settings,
    notify: (release) => post({ release: { ...release, flatpak } }),
  })
  if (userCopy)
    setTimeout(
      () => userCopies.tidy(userCopy).catch((e) => console.error('Update cleanup', e.message)),
      30000,
    ).unref()
  win.once('closed', () => {
    clearInterval(teamTimer)
    updates.stop()
  })
  // Terminals expose their text to a screen reader only while one runs; the
  // value is not a saved option.
  const themeFile = test
    ? path.join(app.getPath('userData'), 'theme')
    : path.join(process.env.XDG_CONFIG_HOME || app.getPath('appData'), 'flowmux', 'theme')
  const shown = (options) => {
    const theme = require('./theme-file.cjs').readTheme(themeFile)
    return {
      ...options,
      user_theme: theme,
      font_family: options.font_family || theme?.font_family,
      font_size: options.font_size ?? theme?.font_size,
      screen_reader: app.isAccessibilitySupportEnabled(),
    }
  }
  const accessibility = () => post({ settings: shown(settings.options) })
  app.on('accessibility-support-changed', accessibility)
  win.once('closed', () => app.off('accessibility-support-changed', accessibility))
  ipcMain.on('desktop:start', (e) => {
    if (!trusted(e) || host) return
    try {
      applyZoom(win)
      post({ settings: shown(settings.options) })
      if (settings.invalidOptions)
        post({ error: 'Could not read the settings, so the defaults are in use. The original file is at ' + settings.invalidOptions })
      // GTK's first-launch tour. Claim it first so a second window does not show it too.
      // Isolated profiles are test runs, as GTK skips the tour under automation.
      if (args.includes('--first-screen')) post({ welcome: true })
      else if (!test && !process.env.FLOWMUX_DESKTOP_PROFILE) {
        try {
          require('node:fs').writeFileSync(path.join(app.getPath('userData'), 'welcome-seen'), '', {
            flag: 'wx',
          })
          post({ welcome: true })
        } catch (err) {
          if (err.code !== 'EEXIST') console.warn('Could not record the welcome tour', err.message)
        }
      }
      openFiles = (files) => files.length && post({ openFiles: files })
      openFiles(pendingFiles.splice(0))
      updates.start()
      host = daemon.connect(
        root,
        post,
        (code) => {
          stopping = host?.close()
          host = null
          if (code !== 0 && sleeping && !quitting) {
            // Release the single-instance lock. The next launch consumes the
            // validated Keep running checkpoint instead of showing a dead UI.
            quitting = true
            win.close()
          } else if (code !== 0 && !quitting)
            post({ error: 'Terminal host stopped. Check the shell and working directory.' })
          else if (!win.isDestroyed()) {
            quitting = true
            win.close()
          }
        },
        {
          ...process.env,
          FLOWMUX_DESKTOP_SHELL: shellPath(settings.options),
          FLOWMUX_DESKTOP_EXIT_DIALOG: '1',
          FLOWMUX_DESKTOP_AGENT_FILE: agentFile,
          // Linux terminal isolation reads its options for each new terminal.
          FLOWMUX_DESKTOP_OPTIONS: path.join(app.getPath('userData'), 'options.json'),
          FLOWMUX_DESKTOP_RESUME_AGENTS:
            settings.options.auto_resume_agent_sessions === false ? '0' : '1',
        },
      )
    } catch (err) {
      post({ error: err.message })
    }
  })
  ipcMain.on('desktop:command', (e, m) => {
    if (!trusted(e) || !m) return
    if (m.op === 'agyAllowOnce') {
      if (settings.options.agy_cli_auto_allow === true) host?.send(m)
      return
    }
    if (m.op === 'terminalLink')
      return openTerminalLink(m).catch((err) => post({ error: err.message }))
    if (m.op === 'terminalFile')
      return openTerminalFile(m).catch((err) => post({ error: err.message }))
    if (m.op === 'historyApplied') {
      if (!firstLayout) {
        try {
          settings.historyApplied()
        } catch (err) {
          post({ error: 'Could not clear restored terminal history. ' + err.message })
        }
      }
      return
    }
    if (m.op === 'recoverChat' && tabs.get(m.id)?.kind.type === 'chat') {
      try {
        // The next launch trusts these IDs to grant image access back to this tab.
        attachments.check(m.id, m.value.draftFiles ?? [])
        for (const files of m.value.pendingFiles ?? []) attachments.check(m.id, files)
        settings.saveDraft(m.id, m.value)
      } catch (err) {
        post({ error: err.message })
      }
      return
    }
    if (m.op === 'editor') {
      editors ??= require('./editor.cjs')(app.getPath('userData'), tabs, post, (m) => host?.send(m))
      return editors.handle(m)
    }
    if (m.op === 'confirmCliClose') return ctl.confirmClose(m)
    if (m.op === 'noticesResult' || m.op === 'chatResult')
      return ctl.complete({ created: m.request, value: m.value, failure: m.failure })
    if (m.op === 'terminalResult')
      return ctl.complete({ created: m.request, text: m.text, failure: m.failure })
    if (m.op === 'shortcuts') {
      if (Array.isArray(m.keys)) browserKeys = m.keys
      return pages?.shortcuts(m.keys)
    }
    if (m.op === 'badge') {
      if (!test && Number.isInteger(m.count) && m.count >= 0) app.setBadgeCount(m.count)
    } else if (m.op === 'notify') {
      // The renderer leaves out a notification whose tab the user is viewing.
      if (
        !test &&
        settings.options.system_notifications_enabled !== false &&
        Notification.isSupported()
      ) {
        const notification = new Notification({
          title: String(m.title || 'Flowmux').slice(0, 300).toWellFormed(),
          ...(process.platform !== 'darwin' && { icon: appIcon }),
          body: String(m.message).slice(0, 300).toWellFormed(),
        })
        // A collected Notification loses its click handler. Some are never closed.
        notices.set(m.nid, notification)
        if (notices.size > 100) notices.delete(notices.keys().next().value)
        notification.on('close', () => notices.delete(m.nid))
        notification.on('click', () => {
          notices.delete(m.nid)
          if (!win.isDestroyed()) {
            if (sleeping || !tabs.has(m.id)) resume()
            post({ notificationClick: m.id })
          }
        })
        notification.show()
      }
    } else if (m.op === 'noticesRead') {
      for (const nid of m.ids) notices.get(nid)?.close()
    } else if (m.op === 'keepRunning') {
      if (!host || sleeping || quitting) return
      try {
        settings.finish(win)
      } catch (err) {
        post({ error: err.message })
        return
      }
      if (settings.options.auto_resume_agent_sessions !== false) host.send({ op: 'saveAgents' })
      sleeping = true
      post({ suspended: true })
      for (const child of children.values()) if (!child.isDestroyed()) child.hide()
      win.hide()
    } else if (m.op === 'releaseWindow') {
      const child = children.get(m.workspace)
      children.delete(m.workspace)
      child?.destroy()
    } else if (m.op === 'showWindow') {
      if (showWindows && !sleeping) {
        const target = m.workspace ? children.get(m.workspace) : win
        if (target?.isMinimized()) target.restore()
        target?.show()
        target?.focus()
      }
    } else if (m.op === 'quit') {
      try {
        settings.snapshot(m.history || {})
      } catch (e) {
        post({ error: e.message })
        return
      }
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
  const remoteReview = require('./ssh-review.cjs')
  ipcMain.handle('desktop:review', async (e, id, commit) => {
    if (!trusted(e) || !tabs.has(id)) throw Error('Unknown surface')
    try {
      const remote = remoteReview.target(latest, id)
      if (remote) return await remoteReview.review(remote, { commit })
      const cwd = paths.get(id)
      const root = (await git(cwd, 'rev-parse', '--show-toplevel')).trimEnd()
      return { diff: await project(cwd, { op: 'review', commit }), root }
    } catch (err) {
      return { error: err.message }
    }
  })
  ipcMain.handle('desktop:service', async (e, q) => {
    if (!trusted(e)) throw Error('Unknown frame')
    if (q.op === 'importGtk' || q.op === 'openGtkProfile') {
      const target = await require('./tools/desktop-import.cjs').pickProfile(
        app,
        dialog,
        BrowserWindow.fromWebContents(e.sender),
        q.op === 'importGtk',
      )
      if (!target) return
      const child = require('node:child_process').spawn(
        process.execPath,
        app.isPackaged ? [] : [app.getAppPath()],
        {
          env: { ...process.env, FLOWMUX_DESKTOP_PROFILE: target },
          detached: true,
          stdio: 'ignore',
        },
      )
      await require('node:events').once(child, 'spawn')
      child.unref()
      return
    }
    if (q.op === 'sessionView') return settings.flowView(q.workspace, q.view, q.positions)
    if (q.op === 'sessionFlow') return sessionFlow(e.sender, q, host)
    if (q.op === 'sessions')
      return Object.values(settings.sessions)
        .filter((s) => !s.terminal)
        .map(({ provider, sessionId, parentId, title, cwd, surface }) => ({ provider, sessionId, parentId, title, cwd, surface }))
    if (q.op === 'codexCopyCandidate') {
      const tab = tabs.get(q.id)
      if (tab?.kind.type !== 'terminal' || latest.ssh?.[q.id]) return
      const { title, kind: { cwd } } = tab
      const id = await require('./session-history.cjs').codexCopyCandidate(title, cwd, isolatedHistory)
      const current = tabs.get(q.id)
      if (current?.title === title && current.kind.cwd === cwd) return id
      return
    }
    if (q.op === 'sessionHistory') {
      if (q.action !== 'close' && !tabs.has(q.id)) throw Error('Tab closed')
      return historyPanel(e.sender, q, host)
    }
    if (process.platform !== 'win32' && host && ['stopHosted', 'otherHosts', 'hostedNotices'].includes(q.op)) {
      const control = async (action) => {
        const result = await ctl.controlHosted(action)
        if (result?.error) throw Error(result.error.message)
        return result
      }
      if (q.op === 'hostedNotices')
        return control({ type: 'notices', epoch: q.epoch, ids: q.ids, action: q.action })
      const confirm = async (message, detail) =>
        (await dialog.showMessageBox(win, { type: 'warning', message, detail,
          buttons: ['Cancel', 'Stop'], defaultId: 0, cancelId: 0 })).response === 1
      if (q.op === 'otherHosts') {
        const others = await control({ type: 'others' })
        if (!others.length) return 'No other Agent Hosts are running.'
        const { response } = await dialog.showMessageBox(win, {
          message: 'Choose another Agent Host to stop',
          buttons: ['Cancel', ...others.map(item => item.path)], defaultId: 0, cancelId: 0,
        })
        const selected = others[response - 1]
        if (selected && await confirm('Stop all agents and shells on this Host?', selected.path))
          await control({ type: 'stopOther', identity: selected.identity })
      } else {
        const { selection, stopTarget } = require('./handoff.cjs')
        const agent = (await ctl.listHosted()).find(a => selection(a) === q.key)
        if (!agent) throw Error('Agent no longer available')
        if (await confirm(q.force ? 'Force terminate agent?' : 'Terminate agent?', agent.label + '\n' + agent.cwd)) {
          await control(stopTarget(await ctl.listHosted(), q.key, q.force === true))
          handoff?.refresh()
        }
      }
      return
    }
    if (q.op === 'attachHosted' && handoff && host) return handoff.attach(q.key, q.destination)
    if (q.op === 'sshHistory') return history.read()
    if (q.op === 'sshPorts') return sshPorts(q)
    if (q.op === 'projectCommands') {
      const dir = projectFolder(q.id)
      try {
        const commands = (dir && require('./project-commands.cjs').load(dir)) || []
        return commands.map(({ id, label, run, confirm }) => ({ id, label, run, confirm }))
      } catch (e) {
        console.warn('Invalid cmux.json in', dir, e.message)
        return []
      }
    }
    if (q.op === 'runProjectCommand') return runProjectCommand(q)
    if (q.op === 'openTig') {
      // Typed into a shell, which stays when tig quits or is not installed.
      const id = await ctl.createTerminal({ pane: paneOf(q.id).id })
      const result = id?.error ? id : await ctl.sendKeys(id, 'tig\r')
      if (result?.error) throw Error(result.error.message)
      return
    }
    // The panel can outlive the tab that opened it, so this needs no tab.
    if (q.op === 'unwatchFolder') return unwatchFolder(q.watch)
    if (q.op === 'version') return app.getVersion()
    if (q.op === 'accountUsage') return settings.accountUsage()
    // Review comments per repository, as GTK keeps its review drafts.
    if (q.op === 'reviewNotes' || q.op === 'saveReviewNotes') {
      if (typeof q.root !== 'string' || (!path.isAbsolute(q.root) && !/^ssh:\/\/[a-f0-9-]{36}\//.test(q.root))) throw Error('Invalid repository')
      const file = path.join(app.getPath('userData'), 'review-notes.json')
      const all = read(file, {}, 'strict')
      const current = Object.hasOwn(all, q.root) ? all[q.root] : []
      if (!Array.isArray(current) || current.some(n =>
        typeof n?.text !== 'string' || typeof n.path !== 'string' ||
        (n.excerpt != null && typeof n.excerpt !== 'string') ||
        (n.range != null && (!Array.isArray(n.range) || n.range.length !== 2 || !n.range.every(Number.isSafeInteger)))
      )) throw Error('Invalid saved review comments')
      if (q.op === 'reviewNotes') return current
      if (!Array.isArray(q.notes) || q.notes.length > 1000) throw Error('Too many review comments')
      if (q.notes.length) all[q.root] = q.notes
      else delete all[q.root]
      if (Buffer.byteLength(JSON.stringify(all)) > 8 * 1024 * 1024)
        throw Error('Review comments are too large')
      save(file, all)
      return true
    }
    if (q.op === 'planLimits') return usage(q.refresh === true, false, q.retry === true)
    if (q.op === 'projectHome') return shell.openExternal('https://github.com/flowmux-ai/flowmux')
    if (q.op === 'checkUpdates') return updates.check()
    if (q.op === 'release') return updates.act(q.action, q.target)
    if (q.op === 'skills') return skills.scan()
    if (q.op === 'checkTeam') {
      const report = await skills.checkTeam()
      for (const [key, name] of [
        ['codex', 'Codex'],
        ['claude', 'Claude Code'],
      ])
        if (observedHooks.has(key)) report[name] += ' · Live session hook observed in this window'
      return report
    }
    if (q.op === 'setupHooks') return skills.setupHooks(q.agent)
    if (q.op === 'doctor') {
      if (process.platform === 'win32') {
        const { rows } = await skills.integrations({ action: 'doctor' })
        return [{ title: 'Windows integrations', entries: rows.map(r => ({
          name: r.agent, status: r.ok ? 'OK' : 'Check', detail: r.error || r.status,
        })) }]
      }
      const { cli } = require('./transport.cjs').bundledCli()
      if (!cli) throw Error('The bundled flowmuxctl is unavailable.')
      const run = require('node:util').promisify(require('node:child_process').execFile)
      const { stdout } = await run(cli, ['--json', '--socket', ctl.endpoint, 'doctor'],
        { timeout: 15000, maxBuffer: 2 * 1024 * 1024 }).catch(e => {
          // A successful inspection with problems returns exit status 1.
          if (e.code === 1 && e.stdout) return e
          throw Error('Could not run flowmuxctl doctor.')
        })
      return JSON.parse(stdout).sections
    }
    if (q.op === 'verifyCodexHooks') {
      if (test) throw Error('Live trust checks are not available in automated UI tests')
      const { agentDirectory, chatEnv } = require('./chat.cjs')
      const agentDir = await agentDirectory('codex')
      return require('./hook-setup.cjs').verify(chatEnv('codex', process.env, { agentDir }), root)
    }
    if (q.op === 'manageSkill') return skills.change(q)
    if (q.op === 'chatDirectory')
      return require('./chat-directory.cjs').chatDirectory(q.path, q.initial)
    if (q.op === 'chatCatalog') {
      if (typeof q.provider !== 'string' || typeof q.cwd !== 'string' || !path.isAbsolute(q.cwd))
        throw Error('Invalid chat settings request')
      // A cached catalog shows at once while the agent is asked again.
      const cache = chatCatalogs()
      return q.cached ? cache.peek(q.provider, q.cwd) : cache.probe(q.provider, q.cwd)
    }
    if (q.op === 'warmChatCatalogs') {
      if (test || !Array.isArray(q.providers) || typeof q.cwd !== 'string') return
      const dir = await require('./chat-directory.cjs').chatDirectory(q.cwd, null)
      if (dir)
        chatCatalogs().warm(
          dir,
          q.providers.filter((p) => typeof p === 'string'),
          q.since,
        )
      return
    }
    if (q.op === 'openChat') {
      const { workspace, pane, agent, cwd } = q
      return openTab(
        workspace
          ? { op: 'chatWorkspace', workspace, agent, cwd }
          : { op: 'surface', pane, kind: 'chat', value: agent, cwd },
      )
    }
    if (q.op === 'terminalAgents') {
      const names = ['codex', 'claude', 'opencode', 'gemini', 'cline', 'agy']
      const { agentExecutable } = require('./team-check.cjs')
      return Object.fromEntries(await Promise.all(names.map(async name =>
        [name, test ? (name === 'agy' ? null : name) : await agentExecutable(process.env, name)])))
    }
    if (q.op === 'chatAgents') {
      const { names: acpNames, programs } = require('./acp.cjs')
      const names = ['Codex', 'Claude', ...Object.values(acpNames), 'Cline']
      const program = (name) =>
        programs[Object.keys(acpNames).find((k) => acpNames[k] === name)] || name.toLowerCase()
      if (test) return names
      const { agentExecutable } = require('./team-check.cjs')
      const available = await Promise.all(
        names.map((name) =>
          name === 'Cline'
            ? require('./chat-catalog.cjs')
                .chatCatalog('cline', root)
                .then(
                  () => true,
                  () => false,
                )
            : agentExecutable(process.env, program(name)),
        ),
      )
      return names.filter((_, i) => available[i])
    }
    if (q.op === 'options') {
      const before = settings.options
      const reload = !q.options && !q.resetGeneral
      const shellChanged =
        reload ||
        q.resetGeneral ||
        (Object.hasOwn(q.options, 'default_shell') &&
          q.options.default_shell !== before.default_shell)
      if (shellChanged && !reload && !q.resetGeneral) shellPath(q.options, true)
      const next = settings.configure(q.options, q.resetGeneral)
      if (shellChanged) host?.send({ op: 'shell', path: shellPath(next) })
      if (next.zoom_percent !== before.zoom_percent || reload) {
        applyZoom(win)
        for (const child of children.values()) if (!child.isDestroyed()) applyZoom(child)
        pages?.refreshZoom()
      }
      if (
        next.persist_browser_session === false &&
        (before.persist_browser_session !== false || reload)
      ) {
        for (const tab of tabs.values())
          if (tab.kind.type === 'browser') urls.set(tab.id, 'about:blank')
        if (latest) settings.update(latest)
      }
      post({ settings: shown(next) })
      if (
        reload ||
        next.chat_auto_allow !== before.chat_auto_allow ||
        next.chat_auto_allow_agents !== before.chat_auto_allow_agents
      )
        chat?.refreshPermissions()
      return next
    }
    const tab = tabs.get(q.id)
    // React unmounts a closed browser after its native view has been removed.
    if (!tab && q.op === 'browser' && ['hide', 'bounds', 'cover'].includes(q.action)) return
    if (!tab) throw Error('Tab closed')
    if (q.op === 'openWebLink' && ['chat', 'browser', 'editor'].includes(tab.kind.type)) {
      const url = require('./github-links.cjs').webUrl(q.url)
      if (!url) throw Error('Expected a web link')
      return shell.openExternal(url)
    }
    if (q.op === 'terminalFiles' && tab.kind.type === 'terminal') {
      // An SSH tab prints paths of another computer.
      if (latest.ssh?.[q.id] || !Array.isArray(q.paths)) return []
      return require('./terminal-files.cjs').terminalFiles(paths.get(q.id), q.paths)
    }
    if (q.op === 'markdownFile' && tab.kind.type === 'editor') {
      const source = tab.kind.session?.active_file
      if (!source || !/\.(md|markdown|mdown)$/i.test(source) || typeof q.path !== 'string' ||
          !q.path || /[:\\\x00-\x1f]/.test(q.path) || path.isAbsolute(q.path))
        throw Error('Expected a relative file link')
      const file = path.resolve(path.dirname(source), q.path)
      return (await require('./chat-files.cjs').localFile(tab.kind.workspace_root, file)).target
    }
    const sessionKey = q.sessionId && settings.sessionKey(tab.kind.agent, q.sessionId)
    if (q.op === 'checkBrowserClose' && tab.kind.type === 'browser')
      return browser().checkClose(q.id, q.confirmed)
    if (q.op === 'previewDocument' && tab.kind.type === 'browser') {
      const { canceled, filePaths } = await dialog.showOpenDialog(win, {
        title: 'Select a document for a static preview',
        defaultPath: q.file?.startsWith('file:') ? require('node:url').fileURLToPath(q.file) : q.file,
        properties: ['openFile'], filters: [{ name: 'Documents', extensions: ['html', 'htm', 'svg', 'md', 'markdown'] }],
      })
      if (canceled || !filePaths.length) return null
      const ext = path.extname(filePaths[0]).toLowerCase()
      const language = new Map([['.html','html'],['.htm','html'],['.md','md'],['.markdown','md'],['.svg','svg']]).get(ext)
      if (!language) throw Error('Choose an HTML, SVG or Markdown file.')
      const bytes = await require('./project.cjs').previewBytes(filePaths[0], 1024 * 1024, 'Preview supports files up to 1 MiB.')
      return { language, source: bytes.toString() }
    }
    if (q.op === 'browser' && tab.kind.type === 'browser') {
      if (q.action === 'bounds' && tab.kind.initial_url?.startsWith('flowmux-ssh-preview://')) {
        const w = latest.spaces.find((w) => w.ssh && contains(w.root, q.id))
        try {
          q.url = tunnels.resolve(w.id, new URL(tab.kind.initial_url).hostname)
        } catch {
          q.url = 'about:blank'
        }
      }
      return browser().call(q.window ? children.get(q.window) : win, q)
    }
    if (tab.kind.type === 'chat') {
      if (attachingChat) await attachingChat
      conversations()
      if (switches.has(q.id) && ['chat', 'steerChat', 'newConversation', 'forkChat', 'continueInTerminal', 'endChat'].includes(q.op))
        throw Error('Wait for the agent switch to finish.')
      if (q.op === 'chatMedia') {
        const target = q.path.startsWith('flowmux-image:')
          ? require('./tool-images.cjs').outputPath(app.getPath('userData'), q.path)
          : (await require('./chat-files.cjs').localFile(tab.kind.cwd, q.path)).target
        const ext = path.extname(target).toLowerCase()
        if (['.webm', '.mp4', '.ogv'].includes(ext)) {
          const bytes = await require('./project.cjs').previewBytes(target, 32 * 1024 * 1024, 'Video exceeds 32 MiB')
          return 'data:video/' + (ext === '.ogv' ? 'ogg' : ext.slice(1)) + ';base64,' + bytes.toString('base64')
        }
        if (!/^\.(png|gif|jpe?g|webp|bmp|svg)$/.test(ext)) throw Error('Unsupported media')
        const url = await imageData(target)
        if (q.copy) {
          const image = require('electron').nativeImage.createFromDataURL(url)
          if (image.isEmpty()) throw Error('Image copy unavailable')
          return clipboard.writeImage(image)
        }
        return url
      }
      if (q.op === 'chatPaths') {
        return require('./chat-files.cjs').existingFiles(tab.kind.cwd, q.paths)
      }
      if (q.op === 'chatFile') {
        return require('./chat-files.cjs').linkedFile(tab.kind.cwd, String(q.path || ''))
      }
      if (q.op === 'stopCheck') return require('./verification.cjs').stop(q.id)
      if (q.op === 'checkTurn') {
        const check = require('./verification.cjs')
        const valid = () => {
          const current = tabs.get(q.id)?.kind
          const s = settings.sessions[sessionKey]
          return current?.type === 'chat' && current.cwd === tab.kind.cwd && current.agent === tab.kind.agent &&
            (!sessionKey || (s?.surface === q.id && s.provider === current.agent && s.cwd === current.cwd))
        }
        if (!valid()) throw Error('This chat is no longer available.')
        let result
        if (q.images === true) result = await check.images(win)
        else {
          if (typeof q.command !== 'string' || !q.command.trim() || q.command.length > 4096 ||
              /[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/.test(q.command)) throw Error('Enter a single command.')
          const choice = await dialog.showMessageBox(win, {
            type: 'warning', message: 'Run this command with your local account?',
            detail: tab.kind.cwd + '\n\n' + q.command + '\n\nThe command and its output may be saved with this chat.',
            buttons: ['Cancel', 'Run'], defaultId: 0, cancelId: 0,
          })
          if (choice.response !== 1 || !valid()) return
          result = await check.command(q.id, tab.kind.cwd, q.command)
        }
        if (result) return { ...result, saved: !!sessionKey && valid() &&
          settings.verify(sessionKey, q.index, q.prompt, result) }
        return
      }
      if (q.op === 'stopChatTask') return chat.stopTask(q.id, q.task)
      if (q.op === 'undoChatFile') {
        const turn = edits.get(q.id)
        const diffs = turn?.files.get(q.path)
        const valid = () => turn === edits.get(q.id) && turn?.key === q.key && !chat.busy(q.id) && tabs.has(q.id)
        if (!diffs || !valid()) throw Error('Only the latest completed turn can be undone here.')
        const done = await require('./chat-files.cjs').undo(tab.kind.cwd, q.path, diffs, async (file, remove) => {
          const choice = await dialog.showMessageBox(win, {
            type: 'warning', message: remove ? 'Remove this newly created file?' : 'Undo changes to this file?',
            detail: file, buttons: ['Cancel', 'Undo changes'], defaultId: 0, cancelId: 0,
          })
          return choice.response === 1 && valid() && turn.files.get(q.path) === diffs
        })
        if (done) turn.files.delete(q.path)
        return done
      }
      if (preparing.has(q.id)) {
        if (q.op === 'stopChat') {
          if (preparing.get(q.id).switched) {
            preparing.get(q.id).cancelled = true
            return chat.stop(q.id)
          }
          preparing.delete(q.id)
          post({ chat: q.id, name: tab.kind.agent, status: 'idle', activity: 'Stopped' })
          return
        }
        if (
          [
            'chat',
            'endChat',
            'newConversation',
            'forkChat',
            'transcript',
            'continueInTerminal',
          ].includes(q.op)
        )
          throw Error('Wait for the current turn to finish')
      }
      if (q.op === 'describeGitHub') return github?.describe(q.url) ?? null
      if (
        branching.has(q.id) &&
        ['chat', 'forkChat', 'newConversation', 'transcript'].includes(q.op)
      )
        throw Error('Wait for this conversation to finish forking.')
      if (q.op === 'assignTeam') {
        const result = await ctl.assignTeam(q.id, q.tasks)
        if (result?.error) throw Error(result.error.message)
        return result
      }
      if (q.op === 'answerChat') return chat.answer(q.id, q.key, q.label, q.answers)
      if (q.op === 'imageBudget') return attachments.budget(q.id, q.files, q.count)
      if (q.op === 'pasteImage') return attachments.save(q.id, q.files, q.bytes, q.preview)
      if (q.op === 'imageThumbnail') return attachments.thumbnail(q.id, q.image)
      if (q.op === 'attachedImage') return attachments.image(q.id, q.image, q.copy === true)
      if (q.op === 'newConversation') {
        // Images of the draft and the queue go on in the new conversation.
        const files = Array.isArray(q.files) ? q.files : []
        for (const image of files) attachments.check(q.id, [image])
        await chat.detach(q.id)
        settings.saveDraft(q.id, { draft: '', pending: [] })
        settings.detachChat(q.id)
        attachments.clear(q.id)
        attachments.restore(q.id, [], files)
        return
      }
      if (q.op === 'forkChat') {
        const parent = q.sessionId && settings.sessions[sessionKey]
        const { cwd, agent } = tab.kind
        const question = q.question
        const files = question?.files ?? []
        await attachments.resolve(q.id, files)
        if (!tabs.has(q.id)) throw Error('Chat closed')
        if (question && (!question.prompt?.trim() || question.prompt.length > maxPromptLength))
          throw Error('Invalid side question')
        if (!q.sessionId && question && agent === 'claude')
          throw Error('Send a message in this Claude chat before asking a side question.')
        const empty =
          !q.sessionId &&
          question &&
          agent === 'codex' &&
          !Object.values(settings.sessions).some((s) => s.surface === q.id)
        const valid = () =>
          tabs.get(q.id)?.kind.agent === agent &&
          paths.get(q.id) === cwd &&
          // Claude copies its saved session even while a turn runs.
          ((agent === 'claude' && q.rewind !== true) || !chat.busy(q.id)) &&
          (empty ||
            (parent &&
              settings.sessions[sessionKey]?.surface === q.id &&
              parent.cwd === cwd &&
              parent.provider === agent))
        if (!valid()) throw Error('Select an idle conversation to fork')
        branching.add(q.id)
        try {
          const rewind = q.rewind === true && settings.rewind(sessionKey, q.checkpoint)
          if (rewind && (question || !['codex', 'claude'].includes(agent)))
            throw Error('Cannot rewind this conversation.')
          const rows = rewind
            ? rewind.rows
            : empty
              ? []
              : settings.transcript(sessionKey, q.checkpoint)
          const next =
            empty || (rewind && !rewind.at)
              ? null
              : await require('./fork.cjs').fork(
                  parent,
                  spawnAgent,
                  rewind ? rewind.at : q.checkpoint,
                )
          if (!valid()) throw Error('The original conversation changed.')
          if (next && parent?.previousChat) next.previousChat = parent.previousChat
          if (next && settings.sessions[settings.sessionKey(agent, next.sessionId)])
            throw Error('Session already exists')
          if (q.rewindFiles === true) {
            if (!rewind?.filesFrom || agent !== 'claude' || parent.pendingFork)
              throw Error('This message has no Claude file checkpoint.')
            const restored = await require('./claude-files.cjs').rewindFiles(
              parent,
              rewind.filesFrom,
              async (files) => {
                if (!valid()) return false
                if (!files.length) return true
                if (test) return process.env.FLOWMUX_TEST_REWIND === '1'
                const answer = await dialog.showMessageBox(win, {
                  type: 'warning',
                  buttons: ['Cancel', 'Restore files and rewind'],
                  cancelId: 0,
                  defaultId: 0,
                  message: 'Restore Claude’s saved copies?',
                  detail: 'Current edits to these files may be lost.\n\n' + files.join('\n'),
                })
                return answer.response === 1 && valid()
              },
              spawnAgent,
            )
            if (!restored) return { cancelled: true }
            if (!valid()) throw Error('Files restored, but the original conversation changed.')
          }
          const visible = parent?.previousChat ? settings.timeline(sessionKey, rows) : rows
          if (rewind) {
            // Rebind this surface only after the provider fork succeeds. Never
            // submit the restored prompt or overwrite the original history.
            if (next)
              settings.remember(
                { ...next, surface: q.id, settings: parent.settings },
                undefined,
                rows,
              )
            else settings.detachChat(q.id)
            await chat.detach(q.id)
            attachments.clear(q.id)
            attachments.restore(q.id, visible, rewind.files)
            return { rows: visible, sessionId: next?.sessionId, draft: rewind.draft, files: rewind.files }
          }
          const child = await ctl.branchChat(q.id)
          if (child?.error) throw Error(child.error.message)
          const target = tabs.get(child)?.kind
          if (!valid() || target?.type !== 'chat' || target.agent !== agent || target.cwd !== cwd)
            throw Error('Could not open a copy of the conversation.')
          if (next) settings.remember({ ...next, surface: child }, undefined, rows)
          attachments.restore(child, visible, files)
          // Publish only after the host has identified this exact child.
          // Neither side questions nor permissions enter the parent's history.
          const { model, effort, speed, access, plan, orchestrator } = q.preferences || {}
          post({
            chat: child,
            branch: {
              rows: visible,
              sessionId: next?.sessionId,
              question: question && { prompt: question.prompt, files },
            },
            preferences: { model, effort, speed, access, plan, orchestrator },
          })
          return child
        } finally {
          branching.delete(q.id)
        }
      }
      if (q.op === 'transcriptWork') {
        const valid = () => {
          const saved = settings.sessions[sessionKey]
          const current = tabs.get(q.id)
          return (
            saved &&
            current?.kind.type === 'chat' &&
            saved.surface === q.id &&
            saved.sessionId === q.sessionId &&
            saved.cwd === current.kind.cwd &&
            saved.provider === current.kind.agent &&
            !e.sender.isDestroyed()
          )
        }
        if (!valid()) return []
        const job = workReader
          .then(async () => {
            if (!valid()) return []
            const session = settings.sessions[sessionKey]
            const result = await require('./restore-work.cjs').restoreWork(
              session,
              settings.transcript(sessionKey),
              isolatedHistory ? { HOME: isolatedHistory } : process.env,
            )
            return valid() ? result : []
          })
          .catch(() => [])
        workReader = job.then(() => {})
        return job
      }
      if (q.op === 'transcript') {
        if (switches.has(q.id)) return []
        const current = tabs.get(q.id)?.kind
        if (current?.agent !== tab.kind.agent && current?.type === 'chat') {
          const key = settings.sessionKey(current.agent, q.sessionId)
          if (settings.sessions[key]?.surface === q.id && settings.sessions[key].cwd === current.cwd)
            return attachments.restore(q.id, settings.timeline(key))
          return []
        }
        const s = settings.sessions[sessionKey]
        if (!s || s.cwd !== tab.kind.cwd || s.provider !== tab.kind.agent) return []
        if (s.surface !== q.id) {
          if (tabs.has(s.surface)) throw Error('This conversation is already open in another tab.')
          await chat.detach(q.id)
          attachments.clear(s.surface)
          attachments.clear(q.id)
          settings.remember({ ...s, surface: q.id })
        }
        return attachments.restore(q.id, settings.timeline(sessionKey))
      }
    }
    async function submitChat() {
      const from = tab.kind.agent
      const agent = q.agent ?? from
      if (agent !== from && (!q.switched || agent !== otherAgent(from))) throw Error('Chat agent changed.')
      if (q.switched) {
        if (q.op !== 'chat' || agent === from || q.switched.from !== from || !q.resume || q.connectOnly ||
            q.model || q.effort || q.speed || q.orchestrator) throw Error('Invalid agent switch.')
        switchInput(q.prompt, q.switchContext)
      }
      const input = await attachments.resolve(q.id, q.files ?? [], agent)
      if (!tabs.has(q.id)) throw Error('Chat closed')
      if (q.op === 'steerChat') {
        const result = await chat.steer(q.id, q.key, {
          prompt: q.prompt,
          ...input,
          model: q.model,
          effort: q.effort,
          orchestrator: q.orchestrator,
          speed: q.speed,
          access: q.access,
          plan: q.plan === true,
        })
        return result
      }
      if (preparing.get(q.id) !== q) return
      const resumeKey = q.resume && settings.sessionKey(tab.kind.agent, q.resume)
      const session = resumeKey && settings.sessions[resumeKey]
      if (
        q.resume &&
        (!session ||
          session.surface !== q.id ||
          session.provider !== tab.kind.agent ||
          session.cwd !== tab.kind.cwd)
      )
        throw Error('Resume this conversation from Agent sessions')
      const { agentDirectory, chatEnv } = require('./chat.cjs')
      const agentDir = test ? undefined : await agentDirectory(agent)
      const acpArgs =
        !test && !chat.busy(q.id)
          ? await require('./acp.cjs').acpArguments(
              agent,
              chatEnv(agent, process.env, { agentDir }),
            )
          : undefined
      // Cline 3's --id forces the TUI. Prefer its ACP transport, keeping
      // JSON + approval files for cline-sr, which does not implement ACP.
      const clineAcp =
        tab.kind.agent === 'cline' &&
        (chatCatalogs().peek('cline', tab.kind.cwd) || (await chatCatalogs().probe('cline', tab.kind.cwd)))
          .clineAcp === true
      let orchestrator
      if (tab.kind.agent === 'agy' && q.orchestrator) {
        const catalog =
          chatCatalogs().peek('agy', tab.kind.cwd) || (await chatCatalogs().probe('agy', tab.kind.cwd))
        orchestrator = require('./chat-catalog.cjs').checkedRoles(catalog, q.model, q.orchestrator)
      }
      if (preparing.get(q.id) !== q) return
      // Continue in a terminal can take the session over while the flags load.
      if (q.resume && settings.sessions[resumeKey]?.surface !== q.id)
        throw Error('Resume this conversation from Agent sessions')
      const location = surfaceLocation(q.id)
      const cliContext = {
        agentDir,
        ...(location || { surface: q.id }),
        socket: daemon.gateway,
        ...(daemon.cliToken ? { cliToken: daemon.cliToken } : {}),
        ...require('./transport.cjs').bundledCli(),
      }
      if (q.switched) {
        if (!test && process.platform !== 'win32' && !agentDir)
          throw Error('Install ' + agent + ' before switching.')
        if (q.cancelled) return
        await chat.detach(q.id, true)
        if (q.cancelled || preparing.get(q.id) !== q) return
        if (tabs.get(q.id)?.kind.agent !== from || settings.sessions[resumeKey]?.surface !== q.id)
          throw Error('The original chat changed.')
        pendingSwitch(q.id, session)
        await openTab({ op: 'chatSwitch', id: q.id, from, to: agent })
        if (q.cancelled || preparing.get(q.id) !== q) return
        if (tabs.get(q.id)?.kind.agent !== agent) throw Error('Chat agent changed.')
        turnSettings.delete(q.id)
      }
      await chat.start(q.id, agent, tab.kind.cwd, q.prompt, q.switched ? undefined : q.resume, {
        ...(q.switched && {
          switched: { from, edited: q.switched.edited === true,
            included: Number(q.switched.included) || 0, omitted: Number(q.switched.omitted) || 0,
            shared: !!q.switchContext, plan: q.plan === true, access: q.access },
          switchContext: q.switchContext,
        }),
        acpArgs,
        connectOnly: q.connectOnly === true,
        orchestrator,
        clineAcp,
        cliContext,
        model: q.model,
        effort: q.effort,
        speed: typeof q.speed === 'string' && q.speed ? q.speed : undefined,
        plan: q.plan === true,
        access: typeof q.access === 'string' ? q.access : undefined,
        trackUsage: !test,
        usageTotal: q.switched ? undefined : session?.usageTotal,
        forkFrom: !q.switched && session?.pendingFork ? session.parentId : undefined,
        forkAt: !q.switched && session?.pendingFork ? session.forkAt : undefined,
        ...input,
      })
      if (q.plan !== true && tabs.has(q.id)) {
        const text = (v) => (typeof v === 'string' ? v : '')
        turnSettings.set(q.id, {
          model: text(q.model),
          orchestrator,
          effort: text(q.effort),
          speed: text(q.speed),
          access: text(q.access),
        })
      }
    }
    if (q.op === 'steerChat' && tab.kind.type === 'chat') return submitChat()
    if (q.op === 'chat' && tab.kind.type === 'chat') {
      if (chat.busy(q.id)) throw Error('Wait for the current turn to finish')
      // Stop may arrive while reading attachments or probing provider flags.
      // A later send on this same tab must not revive the cancelled request.
      preparing.set(q.id, q)
      try {
        await submitChat()
        if (q.cancelled && !chat.busy(q.id) && preparing.get(q.id) === q) {
          await undoSwitch(q.id)
          post({ chat: q.id, name: tab.kind.agent, status: 'idle', activity: 'Stopped' })
        }
      } catch (err) {
        if (q.switched) await undoSwitch(q.id)
        if (preparing.get(q.id) === q) throw err
      } finally {
        if (preparing.get(q.id) === q) preparing.delete(q.id)
      }
      return
    }
    if (q.op === 'stopChat') return chat?.stop(q.id)
    if (q.op === 'endChat') return chat?.detach(q.id)
    // GTK's continue_in_terminal: one process at a time writes the session, so
    // the terminal tab opens once the chat's own process has ended.
    if (q.op === 'continueInTerminal' && tab.kind.type === 'chat') {
      const saved = settings.sessions[sessionKey]
      if (!saved || saved.surface !== q.id || saved.provider !== tab.kind.agent)
        throw Error('This chat has no agent session yet.')
      if (saved.pendingFork) throw Error('Send a message in this branch before continuing in a terminal.')
      if (!host) throw Error('Desktop host unavailable')
      if (chat.busy(q.id)) throw Error('Wait for the current turn to finish')
      // The terminal owns the session from now on; this chat can no longer resume it.
      settings.detachChat(q.id)
      await chat.detach(q.id)
      host.send({
        op: 'resumeSession',
        pane: q.pane,
        provider: tab.kind.agent,
        session: q.sessionId,
        cwd: tab.kind.cwd,
        yolo: false,
      })
      return
    }
    if (q.op === 'image' && tab.kind.type === 'editor')
      return imageData(tab.kind.session.active_file)
    if (q.op === 'watchFile' && tab.kind.type === 'editor')
      return watchFile(tab.kind.session.active_file, q.watch, () => post({ folderChanged: q.watch }))
    if (q.op === 'watchFolder')
      return watchFolder(paths.get(q.id), q, () => post({ folderChanged: q.watch }))
    if (q.op === 'history' || q.op === 'review') {
      const remote = remoteReview.target(latest, q.id)
      if (remote) return remoteReview.review(remote, q)
    }
    return project(paths.get(q.id), q, () => latest.spaces)
  })
  win.on('close', (e) => {
    if (!quitting && host && paths.size && (!test || process.env.FLOWMUX_TEST_BACKGROUND)) {
      e.preventDefault()
      post({ confirmQuit: true })
      return
    }
    try {
      settings.finish(win)
      if (!sleeping) {
        require('node:fs').rmSync(agentFile, { force: true })
        // Ordered behind any pending Keep running save, before shutdown.
        host?.send({ op: 'discardAgents' })
      }
    } catch (err) {
      console.error('Could not save profile', err.message)
      // GTK keeps the window open when its session cannot be saved.
      if (
        !test &&
        dialog.showMessageBoxSync(win, {
          type: 'error',
          message: 'Could not save session',
          detail:
            'Workspace and layout changes since the last successful save will be lost if this window closes now. Resolve the save error and close it again to retry.\n\n' +
            err.message,
          buttons: ['Keep open', 'Close without saving'],
          defaultId: 0,
          cancelId: 0,
        }) === 0
      ) {
        e.preventDefault()
        quitting = false
        return
      }
    }
    if (host) stopping = host.close()
  })
  wc.on('render-process-gone', () => {
    quitting = true
    rendererLost = true
    host?.detach()
    win.destroy()
  })
  const showInitialWindow = () => {
    if (!showWindows) return
    if (settings.maximized) win.maximize()
    win.show()
  }
  // A hidden Wayland surface may get no frame callbacks until it is mapped.
  if (process.platform === 'linux' && process.env.WAYLAND_DISPLAY)
    wc.once('did-finish-load', showInitialWindow)
  else win.once('ready-to-show', showInitialWindow)
  await win.loadFile(path.join(__dirname, 'index.html'))
  require('./transport.cjs').avoidManagedOOM('app-' + appId + '-')
  if (test)
    require(
      bench
        ? './test/memory.cjs'
        : process.env.FLOWMUX_TEST_BACKGROUND
          ? './test/background.cjs'
          : process.env.FLOWMUX_TEST_RECONNECT
            ? './test/reconnect-ui.cjs'
            : './test/live.cjs',
    )(win, paths, post, () => latest, { control: daemon.control, token: daemon.cliToken })
      .then((result) => {
        passed = true
        if (result?.quit) return result.quit()
        quitting = true
        win.close()
      })
      .catch((err) => {
        console.error(err)
        host?.close()
        app.exit(1)
      })
})
app.on('window-all-closed', async () => {
  await stopping
  app.quit()
})
