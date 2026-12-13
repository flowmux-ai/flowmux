// SPDX-License-Identifier: GPL-3.0-or-later
const { randomUUID } = require('node:crypto')
const { whileReady, DialogPending } = require('./page-dialogs.cjs')

function origin(wc) {
  try {
    return new URL(wc.getURL()).host || 'This page'
  } catch {
    return 'This page'
  }
}
function watch(tab, id, post) {
  const wc = tab.view.webContents
  tab.documentKey = randomUUID()
  wc.on('did-frame-navigate', () => {
    tab.documentKey = randomUUID()
  })
  wc.on('will-prevent-unload', (event) => {
    // Chromium needs a synchronous answer here. Reissuing a navigation
    // later would lose POST bodies and could replay the user's request.
    const owner = tab.parent
    const visible = () =>
      owner &&
      !owner.isDestroyed() &&
      owner === tab.parent &&
      !wc.isDestroyed() &&
      !tab.covered &&
      tab.view.getVisible()
    if (!visible() || tab.askingLeave) return
    tab.askingLeave = true
    try {
      const choice = require('electron').dialog.showMessageBoxSync(owner, {
        type: 'warning',
        title: 'Leave site?',
        message: 'Leave site?',
        detail: origin(wc) + ' may have unsaved changes.',
        buttons: ['Cancel', 'Leave'],
        defaultId: 0,
        cancelId: 0,
        noLink: true,
      })
      if (choice === 1 && visible()) event.preventDefault()
      else if (visible()) post({ browser: id, command: 'restoreAddress', url: wc.getURL() })
    } finally {
      tab.askingLeave = false
    }
  })
}

const probe = `(()=>{const e=document.createEvent('BeforeUnloadEvent')
  e.initEvent('beforeunload',false,true)
  return !window.dispatchEvent(e)||!!e.returnValue})()`

async function requestsConfirmation(wc, signal) {
  const root = wc.mainFrame
  if (await wc.executeJavaScriptInIsolatedWorld(1003, [{ code: probe }])) return true
  // The parent cannot dispatch events into cross-origin descendants.
  // WebFrameMain only provides executeJavaScript. Pass a fixed script and
  // accept a boolean, never page-supplied text or a frame's claimed origin.
  const frames = root.framesInSubtree.filter((frame) => frame !== root)
  for (let i = 0; i < frames.length; i += 8) {
    if (signal.aborted) return false
    const results = await Promise.all(
      frames.slice(i, i + 8).map((frame) => frame.executeJavaScript(probe)),
    )
    if (results.includes(true)) return true
  }
  return false
}

// A pane can contain several tabs. Check before destroying any view, since
// cancelling the last confirmation must keep the entire pane alive.
async function check(tab, confirmed) {
  const key = tab?.documentKey ?? null
  const changed = { problem: 'The browser page changed. Close it again to review.' }
  if (confirmed !== undefined) return confirmed === key ? { key } : changed
  const wc = tab?.view.webContents
  if (!wc || wc.isDestroyed() || !wc.getURL()) return { key }
  const controller = new AbortController()
  let timer
  try {
    const dirty = await Promise.race([
      whileReady(wc, () => requestsConfirmation(wc, controller.signal)),
      new Promise((resolve) => {
        timer = setTimeout(() => resolve(null), 3000)
      }),
    ])
    if (wc.isDestroyed() || key !== tab.documentKey) return changed
    if (dirty === null) return { problem: 'Browser did not respond to the close request.' }
    return dirty ? { key, site: origin(wc) } : { key }
  } catch (error) {
    // A detached frame or a pending page dialog can interrupt the probe.
    // Keep the view alive and leave IPC diagnostics out of the user alert.
    if (error instanceof DialogPending) return { problem: error.message }
    if (wc.isDestroyed() || key !== tab.documentKey) return changed
    return { problem: 'Could not check the browser page. Try closing it again.' }
  } finally {
    controller.abort()
    clearTimeout(timer)
  }
}
module.exports = { watch, check }
