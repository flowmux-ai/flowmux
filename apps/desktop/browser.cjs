// SPDX-License-Identifier: GPL-3.0-or-later
const { WebContentsView, session } = require('electron')
function http(input) {
  const url = new URL(input)
  if (!['http:', 'https:'].includes(url.protocol)) throw Error('Use an HTTP or HTTPS URL')
  return url.href
}
module.exports = function browsers(post, settings) {
  const tabs = new Map()
  const partitions = new Set()
  function remove(id) {
    const tab = tabs.get(id)
    if (!tab) return
    tabs.delete(id)
    if (tab.parent && !tab.parent.isDestroyed()) tab.parent.contentView.removeChildView(tab.view)
    if (!tab.view.webContents.isDestroyed()) tab.view.webContents.close()
  }
  function call(win, q) {
    const { id } = q
    let tab = tabs.get(id)
    if (q.action === 'hide') {
      tab?.view.setVisible(false)
      return
    }
    if (!tab) {
      const partition =
        settings.options.persist_browser_session === false ? 'preview' : 'persist:flowmux-browser'
      const ses = session.fromPartition(partition)
      if (!partitions.has(partition)) {
        partitions.add(partition)
        ses.setPermissionRequestHandler((_wc, _p, cb) => cb(false))
        ses.setPermissionCheckHandler(() => false)
      }
      const view = new WebContentsView({
        webPreferences: {
          sandbox: true,
          contextIsolation: true,
          nodeIntegration: false,
          session: ses,
        },
      })
      const wc = view.webContents
      wc.setWindowOpenHandler(() => ({ action: 'deny' }))
      for (const event of ['will-navigate', 'will-redirect'])
        wc.on(event, (ev, url) => {
          try {
            http(url)
          } catch {
            ev.preventDefault()
          }
        })
      tab = { view, parent: null }
      tabs.set(id, tab)
      const changed = () => {
        if (tabs.has(id))
          post({
            browser: id,
            url: wc.getURL(),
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
      wc.on('focus', () => post({ focusSurface: id }))
    }
    const { view } = tab,
      wc = view.webContents
    if (q.action === 'bounds') {
      if (!win || win.isDestroyed()) return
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
      view.setBounds({ x, y, width, height })
      view.setVisible(true)
      if (!tab.started) {
        tab.started = true
        if (q.url && q.url !== 'about:blank') return wc.loadURL(http(q.url))
      }
      return
    }
    if (q.action === 'navigate') return wc.loadURL(http(q.url))
    if (q.action === 'reload') wc.reload()
    if (q.action === 'back' && wc.navigationHistory.canGoBack()) wc.navigationHistory.goBack()
    if (q.action === 'forward' && wc.navigationHistory.canGoForward())
      wc.navigationHistory.goForward()
  }
  return {
    call,
    has: (id) => tabs.has(id),
    remote(id, action, url) {
      const tab = tabs.get(id),
        wc = tab.view.webContents
      if (action === 'title' || action === 'url')
        return { browser_result: { value: action === 'title' ? wc.getTitle() : wc.getURL() } }
      try {
        Promise.resolve(call(tab.parent, { id, action, url })).catch((e) =>
          post({ error: e.message }),
        )
        return 'browser_ok'
      } catch (e) {
        return { error: { code: 'invalid_argument', message: e.message } }
      }
    },
    prune(ids) {
      for (const id of tabs.keys()) if (!ids.has(id)) remove(id)
    },
  }
}
