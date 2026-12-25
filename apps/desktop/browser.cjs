// SPDX-License-Identifier: GPL-3.0-or-later
const { randomUUID } = require('node:crypto')
const path = require('node:path')
const { PageDialogs, framePath } = require('./page-dialogs.cjs')
// Site permissions the user can grant once, named as GTK names them.
function permissionName(kind, details) {
  if (kind === 'media') {
    const types = details?.mediaTypes || []
    const devices = [types.includes('audio') && 'microphone', types.includes('video') && 'camera']
    return devices.filter(Boolean).join(' and ') || 'media devices'
  }
  return {
    'display-capture': 'screen sharing',
    geolocation: 'location',
    notifications: 'notifications',
    pointerLock: 'pointer lock',
    'clipboard-read': 'clipboard',
    mediaKeySystem: 'protected media',
  }[kind]
}
const beforeUnload = require('./before-unload.cjs')
const underlay = require('./page-underlay.cjs')
const dialogPreload = require.resolve('./dialog-preload.cjs')
const BrowserTask = require('./browser-task.cjs')
const downloads = require('./downloads.cjs')
const fileChooser = require('./file-chooser.cjs')
const contextMenu = require('./context-menu.cjs')
const { fromEvent, format } = require('./accelerators.cjs')
const { app, WebContentsView, session, shell, screen, webFrameMain, dialog } = require('electron')
function http(input) {
  const url = new URL(input)
  if (!['http:', 'https:'].includes(url.protocol)) throw Error('Use an HTTP or HTTPS URL')
  return url.href
}
// Address bar text, read as GTK's normalize_uri reads it. Local paths are refused:
// Electron's default fuses let a file:// page fetch any other local file, which
// WebKitGTK does not allow.
function normalize(input) {
  const raw = String(input).trim()
  if (!raw) return 'about:blank'
  const scheme = raw.includes(':') && raw.slice(0, raw.indexOf(':')).toLowerCase()
  if (scheme === 'about' && raw.toLowerCase() === 'about:blank') return 'about:blank'
  if (scheme === 'file' || /^(~|\.\.?)\//.test(raw) || path.isAbsolute(raw))
    throw Error('Local files cannot open in a browser tab')
  if (['http', 'https', 'about'].includes(scheme)) return http(raw)
  if (/^(localhost|127\.|\[::1\])/.test(raw)) return http('http://' + raw)
  if (raw.includes('.') && !raw.includes(' ')) return http('https://' + raw)
  return 'https://www.google.com/search?' + new URLSearchParams({ q: raw })
}
// A page may show its own blob: document, such as a generated PDF; it keeps its
// creator's origin. data: and file: stay blocked, as Chrome blocks them.
function page(input) {
  const url = new URL(input)
  if (url.protocol === 'blob:' && /^https?:\/\//.test(url.origin)) return url.href
  return http(input)
}
function popupAddress(url) {
  if (url === 'about:blank' || url === '') return true
  try {
    const target = new URL(page(url))
    return !target.username && !target.password
  } catch {
    return false
  }
}
// Name who asks: a proxy sees the password too, and it is not the page's site.
function signInMessage(url, { isProxy, host, port, realm }) {
  const asks = isProxy ? 'The proxy server ' + host + ':' + port : new URL(url).origin
  return (
    asks +
    ' requires a user name and password.' +
    (realm ? '\nIt says: “' + realm.slice(0, 256) + '”' : '')
  )
}
// GTK's default_browser_engine labels choose a profile for new tabs; every
// profile still uses this Chromium view. A custom name gets its own store.
function partitionFor(options) {
  const engine = options.default_browser_engine
  const name =
    engine?.kind === 'chrome' || engine?.kind === 'firefox'
      ? engine.kind
      : engine?.kind === 'custom'
        ? 'custom-' +
          require('node:crypto')
            .createHash('sha256')
            .update(String(engine.name ?? ''))
            .digest('hex')
            .slice(0, 16)
        : ''
  if (options.persist_browser_session === false) return name ? 'preview-' + name : 'preview'
  return 'persist:flowmux-browser' + (name && '-' + name)
}
module.exports = function browsers(post, settings, send, desktop) {
  // App shortcuts reach the renderer, as GTK's window accelerators take keys
  // before the web view. Page shortcuts below keep their browser actions.
  let appKeys = new Set()
  const tabs = new Map()
  const partitions = new Set()
  // Chromium shares page zoom by host within one session. Remember only
  // explicit overrides so navigation never compounds the window zoom.
  const pageZoom = new Map()
  const zoomKey = (tab) =>
    tab.partition + '/' + (URL.parse(tab.view.webContents.getURL())?.hostname || '')
  const load = (tab, url) =>
    tab.view.webContents.loadURL(url).catch((error) => {
      // A cancelled or superseded navigation keeps the current view.
      // did-fail-load has already shown any other failure.
      if (error.code !== 'ERR_ABORTED' && !tab.failed) throw error
    })
  function applyZoom(tab) {
    const wc = tab.view.webContents
    const factor = (desktop.getZoomFactor() * tab.zoom) / 100
    if (Math.abs(wc.getZoomFactor() - factor) > 0.0001) wc.setZoomFactor(factor)
  }
  // Chromium can finish an HTML exit while macOS is still leaving the Space.
  // A second grant then lets Escape close the window's fullscreen state but
  // strand the document in fullscreen. Serialize grants for that window only.
  const leaving = new WeakMap()
  function leavingSpace(win, wc) {
    if (leaving.has(win) || win.isDestroyed()) return
    const transition = new Promise((resolve) => {
      const finish = (exited) => {
        clearTimeout(timer)
        win.off('leave-full-screen', left)
        win.off('closed', cancelled)
        leaving.delete(win)
        resolve(exited)
      }
      const frame = wc.mainFrame
      const left = async () => {
        // AppKit can consume Escape during entry. Electron then emits both
        // leave events even though Chromium still has a fullscreen element.
        if (!wc.isDestroyed() && wc.mainFrame === frame)
          await wc
            .executeJavaScriptInIsolatedWorld(1102, [
              { code: 'document.fullscreenElement ? document.exitFullscreen() : undefined' },
            ])
            .catch(() => {})
        if (leaving.get(win) === transition) finish(true)
      }
      const cancelled = () => finish(false)
      const timer = setTimeout(cancelled, 3000)
      win.once('leave-full-screen', left)
      win.once('closed', cancelled)
    })
    leaving.set(win, transition)
  }
  function remove(id) {
    const tab = tabs.get(id)
    if (!tab) return
    tabs.delete(id)
    tab.cookieImport?.cancel()
    tab.feedback?.close()
    underlay.revoke(tab)
    clearTimeout(tab.pending)
    clearTimeout(tab.titleTimer)
    tab.control.invalidate()
    tab.dialogs.close()
    tab.downloads.close()
    if (tab.parent && !tab.parent.isDestroyed()) tab.parent.contentView.removeChildView(tab.view)
    // window.close() destroys the native child before the layout removes its tab.
    const wc = tab.view.webContents
    if (wc && !wc.isDestroyed()) wc.close()
  }
  // Adopt Chromium's existing child instead of navigating again. This keeps
  // window.opener, postMessage, redirects and POST bodies attached to the tab.
  function popups(tab, id) {
    const wc = tab.view.webContents
    // Chromium's transient user activation lasts 5 s and one popup consumes it.
    // GTK opens every script window; a gesture keeps pages from flooding the pane.
    const activate = () => {
      tab.gesture = performance.now() + 5000
    }
    const blocked = () => {
      tab.control.record('popup_blocked', tab.generation)
      post({ browser: id, popupBlocked: Date.now() })
      return { action: 'deny' }
    }
    wc.on('before-mouse-event', (_, e) => {
      if (e.type === 'mouseDown') activate()
    })
    wc.on('before-input-event', (_, e) => {
      if (e.type === 'keyDown' && ['Enter', ' '].includes(e.key)) activate()
    })
    wc.setWindowOpenHandler(({ url }) => {
      if (!tab.view.getVisible() || tab.covered || !(tab.gesture > performance.now()))
        return blocked()
      tab.gesture = 0
      if (!popupAddress(url)) return blocked()
      return {
        action: 'allow',
        outlivesOpener: true,
        overrideBrowserWindowOptions: {
          webPreferences: {
            sandbox: true,
            contextIsolation: true,
            nodeIntegration: false,
            session: wc.session,
            preload: dialogPreload,
          },
        },
        createWindow(options) {
          const child = randomUUID()
          const contents = call(
            null,
            { id: child },
            { ...options, openerId: id, blankPopup: !url || url === 'about:blank' },
          )
          tab.control.record('popup', tab.generation, child)
          send({ op: 'browserPopup', source: id, id: child })
          return contents
        },
      }
    })
  }
  function call(win, q, child) {
    const { id } = q
    let tab = tabs.get(id)
    if (q.action === 'thumbnail') {
      // Overview must never launch a page, bring it forward or change its bounds.
      if (!tab || tab.parent !== win || tab.thumbnail) return
      const { width, height } = tab.view.getBounds()
      const scale = screen.getDisplayMatching(win.getBounds()).scaleFactor
      if (!width || !height || width * height * scale ** 2 > 9000000) return
      const wc = tab.view.webContents
      const generation = tab.generation
      tab.thumbnail = true
      return capture().finally(() => {
        tab.thumbnail = false
      })
      async function capture() {
        const image = await wc.capturePage(undefined, { stayHidden: true }).catch(() => null)
        if (!image || image.isEmpty() || tabs.get(id) !== tab || tab.parent !== win ||
            wc.isDestroyed() || tab.generation !== generation) return
        const size = image.getSize()
        const ratio = Math.min(1, 480 / size.width, 300 / size.height)
        const thumbnail = image.resize({ width: Math.max(1, Math.floor(size.width * ratio)) })
        return 'data:image/jpeg;base64,' + thumbnail.toJPEG(80).toString('base64')
      }
    }
    if (q.action === 'cover') {
      if (!tab || tab.parent !== win || (!tab.covered && !tab.view.getVisible())) return
      tab.cookieImport?.cancel()
      tab.feedback?.stop()
      tab.covered = true
      // The shell composites covered pages inside their pane, including HTML fullscreen.
      if (tab.fullscreen && tab.bounds) tab.view.setBounds(tab.bounds)
      if (q.deferStream) {
        underlay.revoke(tab)
        tab.view.setVisible(false)
        return
      }
      const scale = screen.getDisplayMatching(win.getBounds()).scaleFactor
      const stream = underlay.start(tab, desktop, scale)
      if (stream) {
        tab.view.setVisible(false)
        return stream
      }
    }
    if (q.action === 'cover' || q.action === 'coverStill') {
      // A blocking page prompt or unavailable tab stream can still supply
      // a single bounded compositor image.
      if (!tab?.covered || tab.parent !== win) return
      underlay.revoke(tab)
      const { view } = tab
      const { width, height } = view.getBounds()
      const scale = screen.getDisplayMatching(win.getBounds()).scaleFactor
      if (width * height * scale ** 2 > 9000000) return view.setVisible(false)
      if (tab.capture) return tab.capture

      const wc = view.webContents
      const url = wc.getURL()
      const copy = () => wc.capturePage(undefined, { stayHidden: true, stayAwake: true })
      // Chromium may discard the previous compositor surface on navigation.
      // Retry once on the next frame, within the same hide deadline.
      const capture = copy().catch(async () => {
        if (!tab.covered || wc.isDestroyed()) return
        wc.invalidate()
        await new Promise((resolve) => setTimeout(resolve, 16))
        if (tab.covered && view.getVisible() && !wc.isDestroyed()) return copy()
      })
      // Removing the view before Chromium copies the frame cancels that
      // copy. Bound the delay and never hide a page that was reopened.
      const hide = () => {
        if (tab.covered && tabs.get(id) === tab && tab.parent === win && !wc.isDestroyed())
          view.setVisible(false)
      }
      const timeout = setTimeout(hide, 70)
      tab.capture = capture
        .then((image) => {
          if (
            !image ||
            image.isEmpty() ||
            tabs.get(id) !== tab ||
            tab.parent !== win ||
            !tab.covered ||
            wc.isDestroyed() ||
            url !== wc.getURL()
          )
            return
          const size = image.getSize()
          const ratio = Math.sqrt(1500000 / (size.width * size.height))
          if (ratio < 1)
            image = image.resize({
              width: Math.max(1, Math.floor(size.width * ratio)),
              quality: 'good',
            })
          const data = image.toJPEG(88)
          return data.length <= 2 * 1024 * 1024 ? data : undefined
        })
        .catch(() => undefined)
        .finally(() => {
          clearTimeout(timeout)
          hide()
          tab.capture = null
        })
      return tab.capture
    }
    if (q.action === 'hide') {
      if (tab && tab.parent === win) {
        tab.cookieImport?.cancel()
        tab.feedback?.stop()
        underlay.revoke(tab)
        tab.covered = false
        tab.view.setVisible(false)
      }
      return
    }
    if (!tab) {
      const partition = tabs.get(child?.openerId)?.partition ?? partitionFor(settings.options)
      const ses = session.fromPartition(partition)
      if (!partitions.has(partition)) {
        partitions.add(partition)
        ses.setPermissionRequestHandler((page, kind, grant, details) => {
          if (underlay.handles(page, kind, details))
            return underlay.permission(page, kind, grant, details)
          const owner = Array.from(tabs.values()).find((t) => t.view.webContents === page)
          // GTK enables HTML fullscreen; the visible tab then fills its window.
          if (kind === 'fullscreen') {
            const win = owner?.parent
            if (!win || !owner.view.getVisible() || owner.covered) return grant(false)
            if (process.platform !== 'darwin') return grant(true)
            const frame = page.mainFrame
            const allow = (ready) => {
              if (
                !ready ||
                page.isDestroyed() ||
                page.mainFrame !== frame ||
                win.isDestroyed() ||
                owner.parent !== win ||
                !owner.view.getVisible() ||
                owner.covered
              )
                return grant(false)
              owner.enteredSpace = !win.isFullScreen()
              grant(true)
            }
            const transition = leaving.get(win)
            if (transition) transition.then(allow)
            else allow(true)
            return
          }
          // As in GTK, a page's Copy button works without asking. Chromium names only
          // plain writes made during a click or key press this way; the rest still ask.
          if (kind === 'clipboard-sanitized-write') return grant(!!owner)
          const name = permissionName(kind, details)
          if (!owner?.dialogs || !name) return grant(false)
          const origin = (url) => {
            try {
              return new URL(url).origin
            } catch {
              return 'Unknown'
            }
          }
          owner.dialogs.ask(
            'Allow ' + name + '?',
            'Top-level page: ' +
              origin(page.getURL()) +
              '\nRequesting frame origin: ' +
              origin(details?.requestingUrl) +
              '\nAllow only if you trust this page and its embedded content.',
            grant,
          )
        })
        ses.setPermissionCheckHandler((_page, kind) => kind === 'fullscreen')
        ses.on('will-download', (event, item, source) => {
          // Only the initiating tab owns the item, even if other browser views share this session.
          for (const t of tabs.values()) {
            if (t.view.webContents === source) {
              try {
                const key = t.downloads.add(item)
                t.control.record('download', t.generation, key)
              } catch {
                event.preventDefault()
              }
              return
            }
          }
          event.preventDefault()
        })
      }
      const view = new WebContentsView({
        ...(child?.webContents && { webContents: child.webContents }),
        webPreferences: {
          ...child?.webPreferences,
          sandbox: true,
          contextIsolation: true,
          nodeIntegration: false,
          session: ses,
          preload: dialogPreload,
        },
      })
      const wc = view.webContents
      wc.on('context-menu', (_, params) => {
        let openLink
        try {
          openLink =
            http(params.linkURL) && ((url) => post({ browser: id, command: 'openLink', url }))
        } catch {}
        contextMenu.show(wc, params, { page: true, window: tab.parent, openLink })
      })
      // Do not retain the createWindow options or a form POST in event listeners.
      const popup = Boolean(child)
      if (popup) view.setVisible(false)
      for (const event of ['will-navigate', 'will-redirect'])
        wc.on(event, (ev, url) => {
          if (popup) {
            if (!popupAddress(url)) ev.preventDefault()
            return
          }
          try {
            page(url)
          } catch {
            ev.preventDefault()
          }
        })
      tab = {
        view,
        partition,
        popup,
        parent: null,
        zoom: 100,
        generation: 0,
        control: new BrowserTask(id, (task) => {
          if (tabs.get(id) === tab) post({ browser: id, task })
        }),
        downloads: downloads(
          (items) => post({ browser: id, downloads: items }),
          shell,
          (row, started) => {
            if (!tab.control.id) return
            const key = 'download:' + row.id
            if (!started && !tab.control.results.some((r) => r.key === key)) return
            tab.control.result({
              key,
              title: started ? 'Download started' : row.status,
              detail: row.name,
              download_id: row.id,
              complete: !!row.file,
            })
          },
          // Tests never write into the user's Downloads folder.
          process.argv.includes('--integration-test')
            ? path.join(app.getPath('userData'), 'Downloads')
            : app.getPath('downloads'),
        ),
      }
      function forward(input, event) {
        const key = {
          key: input.key,
          code: input.code,
          ctrlKey: input.control,
          altKey: input.alt,
          shiftKey: input.shift,
          metaKey: input.meta,
        }
        const parsed = fromEvent(key)
        if (!parsed || !appKeys.has(format(parsed)) || !tab.parent || !view.getVisible()) return
        event.preventDefault()
        post({ browser: id, shortcutKey: key })
      }
      wc.on('enter-html-full-screen', () => {
        tab.fullscreen = true
        if (tab.parent && !tab.parent.isDestroyed() && !tab.covered && view.getVisible()) {
          const [width, height] = tab.parent.getContentSize()
          tab.parent.contentView.addChildView(view) // topmost
          view.setBounds({ x: 0, y: 0, width, height })
        }
        post({ browser: id, fullscreen: true })
      })
      wc.on('leave-html-full-screen', () => {
        if (tab.enteredSpace && tab.parent) leavingSpace(tab.parent, wc)
        tab.enteredSpace = false
        tab.fullscreen = false
        if (tab.bounds) view.setBounds(tab.bounds)
        post({ browser: id, fullscreen: false })
      })
      wc.on('before-input-event', (event, input) => {
        if (input.type !== 'keyDown' || input.isComposing) return
        if (tab.fullscreen && input.key === 'Escape') {
          event.preventDefault()
          return wc
            .executeJavaScriptInIsolatedWorld(1102, [
              { code: 'document.exitFullscreen().catch(() => {})' },
            ])
            .catch(() => {})
        }
        if (input.alt || !(process.platform === 'darwin' ? input.meta : input.control))
          return forward(input, event)
        const key = input.key.toLowerCase()
        if (input.shift && key !== '+') return forward(input, event)
        const action = {
          l: 'address',
          f: 'search',
          r: 'reload',
          '+': 'in',
          '=': 'in',
          '-': 'out',
          0: 'reset',
        }[key]
        if (!action) return forward(input, event)
        if (!tab.parent || !view.getVisible()) return
        event.preventDefault()
        if (action === 'address' || action === 'search') {
          tab.parent.webContents.focus()
          post({ browser: id, command: action })
        } else call(tab.parent, { id, action })
      })
      wc.on('found-in-page', (_, result) => {
        if (tabs.get(id) === tab && result.requestId === tab.request && result.finalUpdate)
          post({ browser: id, matches: result.matches, ordinal: result.activeMatchOrdinal })
      })
      wc.on('did-navigate', () => {
        tab.request = null
        tab.zoom = pageZoom.get(zoomKey(tab)) ?? 100
        applyZoom(tab)
        post({ browser: id, matches: 0, ordinal: 0, zoom: tab.zoom, crashed: false })
      })
      // Chromium leaves a failed page blank. Links, Reload and Back have no other report.
      wc.on('did-fail-load', (_event, code, text, address, main) => {
        if (!main || code === -3 || tabs.get(id) !== tab) return
        const url = URL.parse(address)
        if (url) url.username = url.password = ''
        tab.failed = true
        post({
          browser: id,
          loadError: { url: url?.href ?? address, text: text || 'Error ' + code },
        })
      })
      wc.on('did-navigate', () => {
        if (!tab.failed) return
        tab.failed = false
        post({ browser: id, loadError: null })
      })
      wc.on('login', (event, details, auth, answer) => {
        event.preventDefault()
        // Answering with nothing shows the server's own 401 page.
        tab.dialogs.ask(
          auth.isProxy ? 'Sign in to the proxy' : 'Sign in to this site',
          signInMessage(details.url, auth),
          (entry) => (entry ? answer(entry.username, entry.password) : answer()),
          true,
        )
      })
      tabs.set(id, tab)
      tab.cookieImport = require('./browser-import.cjs')(tab)
      tab.feedback = require('./browser-feedback.cjs')(
        tab,
        (feedback) => {
          if (tabs.get(id) === tab) post({ browser: id, feedback })
        },
        path.join(app.getPath('userData'), 'browser-feedback'),
      )
      beforeUnload.watch(tab, id, post)
      wc.on('did-frame-navigate', (_event, _url, _status, _text, main, pid, routingId) => {
        if (main || wc.isDestroyed()) return
        const path = framePath(wc.mainFrame, webFrameMain.fromId(pid, routingId))
        if (path) wc.send('browser:frame-committed', path)
      })
      tab.dialogs = new PageDialogs(wc, (dialog) => {
        if (tabs.get(id) !== tab) return
        if (dialog) tab.control.record('dialog', tab.generation)
        post({ browser: id, pageDialog: dialog })
      })
      tab.files = fileChooser(
        wc,
        async (chooser) => {
          // Integration runs answer through the CLI and never show OS pickers,
          // so the chooser stays pending instead of being cancelled.
          if (process.argv.includes('--integration-test')) return undefined
          const options = {
            title: chooser.source,
            filters: chooser.directories ? undefined : chooser.filters,
            defaultPath: chooser.file,
            properties: chooser.directories
              ? ['openDirectory']
              : ['openFile', ...(chooser.multiple ? ['multiSelections'] : [])],
          }
          const picked = await (tab.parent && !tab.parent.isDestroyed()
            ? dialog.showOpenDialog(tab.parent, options)
            : dialog.showOpenDialog(options))
          return picked.canceled ? null : picked.filePaths
        },
        (chooser, status, files) => {
          if (status === 'waiting') chooser.task = tab.control.id
          if (tabs.get(id) !== tab || !chooser.task || chooser.task !== tab.control.id) return
          const names = (files || []).slice(0, 20).map((file) => path.basename(file))
          tab.control.result({
            key: 'upload:' + chooser.id,
            title: {
              waiting: 'Waiting for file selection',
              selected: 'Files selected — upload unconfirmed',
              cancelled: 'File selection cancelled',
              failed: 'File selection failed',
            }[status],
            detail: [chooser.source, names.join(', ')].filter(Boolean).join('\n'),
            chooser_id: chooser.id,
            status,
          })
        },
      )
      popups(tab, id)
      const changed = () => {
        if (tabs.get(id) !== tab || wc.isDestroyed()) return
        if (!tab.titleTimer) {
          // Animated unread counters shouldn't publish a full PTY layout per frame.
          tab.titleTimer = setTimeout(() => {
            tab.titleTimer = null
            if (wc.isDestroyed()) return
            const title = wc.getTitle().trim().slice(0, 256)
            if (!title || title === tab.title || title === wc.getURL()) return
            tab.title = title
            send({ op: 'titleSignal', id, title })
          }, 150)
        }

        post({
          browser: id,
          url: wc.getURL(),
          // A script-created blank document is a live page with an opener.
          // The Flowmux placeholder belongs only to user-created empty tabs.
          popupDocument: popup,
          title: wc.getTitle(),
          back: wc.navigationHistory.canGoBack(),
          forward: wc.navigationHistory.canGoForward(),
        })
      }
      for (const e of [
        'did-navigate',
        'did-navigate-in-page',
        'page-title-updated',
        'did-stop-loading',
      ])
        wc.on(e, changed)
      const resetDocument = () => {
        tab.cookieImport.cancel()
        tab.files?.clear()
        tab.feedback.stop()
        tab.gesture = 0
        tab.refs = undefined
        tab.generation++
      }
      wc.on('did-start-navigation', (_event, _url, _inPlace, main) => {
        if (main === false) return
        resetDocument()
        post({ browser: id, feedback: null })
        tab.control.record('navigation', tab.generation)
      })
      wc.on('render-process-gone', () => {
        if (tabs.get(id) !== tab) return
        resetDocument()
        tab.control.invalidate()
        tab.control.publish()
        post({ browser: id, feedback: null, crashed: true })
      })
      wc.on('focus', () => post({ focusSurface: id }))
      if (child) {
        const opener = tab.opener = child.openerId
        tab.started = true
        tab.blankPopup = child.blankPopup
        tab.refresh = changed
        wc.on('did-start-loading', () => {
          tab.loaded = false
        })
        wc.on('did-finish-load', () => {
          tab.loaded = true
        })
        tab.pending = setTimeout(() => remove(id), 10000)
        wc.once('destroyed', () => {
          if (tabs.get(id) !== tab) return
          tab.popupClosed = true
          send({ op: 'close', id, opener })
        })
        return wc
      }
    }
    const { view } = tab,
      wc = view.webContents
    if (
      [
        'importCookies',
        'applyCookies',
        'cancelCookies',
        'pickElement',
        'cancelFeedback',
        'feedbackPrompt',
      ].includes(q.action)
    ) {
      if (!win || tab.parent !== win || tab.covered || !view.getVisible())
        throw Error('Show the browser tab before using this action.')
      if (q.action === 'importCookies') return tab.cookieImport.begin()
      if (q.action === 'applyCookies') return tab.cookieImport.apply(q)
      if (q.action === 'cancelCookies') return tab.cookieImport.cancel()
      if (q.action === 'pickElement') return tab.feedback.begin()
      if (q.action === 'feedbackPrompt') return tab.feedback.prompt(q.comment)
      tab.feedback.close()
      post({ browser: id, feedback: null })
      return
    }
    if (q.action === 'task') {
      if (win === tab.parent && !tab.covered) tab.control.user(q.task, q.revision, q.command)
      return
    }
    if (q.action === 'answerDialog') {
      // A child may ask a question before it ever receives its first bounds.
      if (!win || (tab.parent && win !== tab.parent)) throw Error('Browser target changed')
      return tab.dialogs.control(q.answer, true)
    }
    if (q.action === 'related') {
      const related = tab.control.results.find(item => item.key === q.key)?.related
      const target = tabs.get(related)
      if (!target || target.opener !== id || target.popupClosed || target.view.webContents.isDestroyed())
        throw Error('The related tab is no longer available.')
      return post({ focusSurface: related })
    }
    if (q.action === 'download') return tab.downloads.act(q.command, q.download)
    if (q.action === 'bookmarks') return settings.bookmarks()
    if (q.action === 'removeBookmark') return settings.bookmarks({ url: http(q.url), remove: true })
    if (q.action === 'bookmark') {
      const address = new URL(http(wc.getURL()))
      if (address.username || address.password)
        throw Error('Cannot bookmark a URL with credentials.')
      return settings.bookmarks({ url: address.href, title: wc.getTitle() })
    }
    if (q.action === 'syncTask') {
      tab.refresh?.()
      if (tab.control.id) tab.control.publish()
      return
    }
    if (q.action === 'bounds') {
      if (!win || win.isDestroyed()) return
      underlay.revoke(tab)
      tab.covered = false
      if (tab.parent !== win) {
        if (tab.parent && !tab.parent.isDestroyed()) tab.parent.contentView.removeChildView(view)
        win.contentView.addChildView(view)
        tab.parent = win
      }
      const scale = win.webContents.getZoomFactor()
      const rect = q.bounds
      const x = Math.round(rect.x * scale),
        y = Math.round(rect.y * scale)
      const width = Math.round((rect.x + rect.width) * scale) - x,
        height = Math.round((rect.y + rect.height) * scale) - y
      if (![x, y, width, height].every(Number.isFinite)) return view.setVisible(false)
      const [w, h] = win.getContentSize()
      if (
        x < 0 ||
        y < Math.round(40 * scale) ||
        x + width > w + 2 ||
        y + height > h + 2 ||
        width < 1 ||
        height < 1
      )
        return view.setVisible(false)
      tab.bounds = { x, y, width, height }
      // Keep the latest pane rectangle for covering or leaving HTML fullscreen.
      if (tab.fullscreen) {
        const [width, height] = win.getContentSize()
        view.setBounds({ x: 0, y: 0, width, height })
        return view.setVisible(true)
      }
      view.setBounds(tab.bounds)
      view.setVisible(!q.blank)
      if (!tab.started) {
        tab.started = true
        if (q.url && q.url !== 'about:blank') return load(tab, http(q.url))
      }
      return
    }
    if (q.action === 'search') {
      if (!q.text) {
        tab.request = null
        wc.stopFindInPage('clearSelection')
        post({ browser: id, matches: 0, ordinal: 0 })
      } else tab.request = wc.findInPage(q.text, { forward: !q.previous, findNext: !q.next })
      return
    }
    if (q.action === 'focus') return wc.focus()
    if (q.action === 'inspect') return wc.openDevTools({ mode: 'detach' })
    if (['in', 'out', 'reset'].includes(q.action)) {
      const key = zoomKey(tab)
      const zoom =
        q.action === 'reset'
          ? 100
          : Math.max(50, Math.min(300, tab.zoom + (q.action === 'in' ? 10 : -10)))
      if (zoom === 100) pageZoom.delete(key)
      else pageZoom.set(key, zoom)
      for (const [other, t] of tabs) {
        if (!t.view.webContents.isDestroyed() && zoomKey(t) === key) {
          t.zoom = zoom
          applyZoom(t)
          post({ browser: other, zoom })
        }
      }
      return
    }
    // `input` is address bar text; `url` comes from bookmarks and the CLI.
    if (q.action === 'navigate')
      return load(tab, q.input != null ? normalize(q.input) : http(q.url))
    if (q.action === 'reload') wc.reload()
    if (q.action === 'back' && wc.navigationHistory.canGoBack()) wc.navigationHistory.goBack()
    if (q.action === 'forward' && wc.navigationHistory.canGoForward())
      wc.navigationHistory.goForward()
  }
  return {
    call,
    remove,
    refreshZoom() {
      for (const tab of tabs.values()) if (!tab.view.webContents.isDestroyed()) applyZoom(tab)
    },
    shortcuts(keys) {
      if (Array.isArray(keys)) appKeys = new Set(keys.filter((k) => typeof k === 'string'))
    },
    checkClose(id, confirmed) {
      return beforeUnload.check(tabs.get(id), confirmed)
    },
    resumePreview(id, url) {
      const tab = tabs.get(id)
      if (tab?.started && !tab.view.webContents.isDestroyed())
        tab.view.webContents.loadURL(http(url)).catch(() => {})
    },
    has: (id) => tabs.has(id),
    remote(id, query, valid, options, compile) {
      return require('./automation.cjs').remote({
        id,
        query,
        valid,
        compile,
        tabs,
        call,
        ...options,
      })
    },
    prune(ids) {
      for (const [id, tab] of tabs) {
        if (ids.has(id)) {
          clearTimeout(tab.pending)
          tab.pending = null
        } else if (!tab.pending || !ids.size) remove(id)
      }
    },
  }
}
module.exports.normalize = normalize
module.exports.partitionFor = partitionFor
module.exports.popupAddress = popupAddress
module.exports.signInMessage = signInMessage
