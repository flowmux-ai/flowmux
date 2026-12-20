// SPDX-License-Identifier: GPL-3.0-or-later
// Native WebContentsViews are above the React dialog layer. While the
// dialog is open, Chromium can composite that tab into a muted video
// without copying JPEGs through the main process on every frame.
const pending = new WeakMap()

function revoke(tab) {
  const page = tab.view.webContents
  pending.delete(page)
  if (tab.restoreThrottling) {
    tab.restoreThrottling = false
    if (page && !page.isDestroyed()) page.setBackgroundThrottling(true)
  }
}
function start(tab, desktop, scale) {
  revoke(tab)
  if (tab.dialogs?.current || !desktop || desktop.isDestroyed()) return
  const page = tab.view.webContents
  const { width, height } = tab.view.getBounds()
  if (width < 2 || height < 2 || page.isDestroyed()) return
  const ratio = Math.min(scale, Math.sqrt(1500000 / (width * height)))
  try {
    // This single-use tab ID is bound to the local shell, including when
    // that renderer hosts a portal in a detached window.
    const source = page.getMediaSourceId(desktop)
    if (!source) return
    // A hidden native view can otherwise stop repainting even though its
    // pixels are still visible in the shell.
    if (page.getBackgroundThrottling()) {
      page.setBackgroundThrottling(false)
      tab.restoreThrottling = true
    }
    pending.set(page, { tab, desktop, until: performance.now() + 1500 })
    return { source, width: Math.floor(width * ratio), height: Math.floor(height * ratio) }
  } catch {
    return
  }
}

const shellCapture = (kind, details) =>
  kind === 'display-capture' && details?.securityOrigin === 'file:///'

// Chromium can ask after the dialog closed. Never show that request as a site prompt.
function handles(page, kind, details) {
  return pending.has(page) || shellCapture(kind, details)
}

// Electron routes a tab stream request to the source tab's partition.
// No screen/window sources are issued. Browsing origins, subframes, audio,
// camera, microphone and requests outside this handoff remain denied.
function permission(page, kind, reply, details) {
  const ticket = pending.get(page)
  if (
    !ticket ||
    !shellCapture(kind, details) ||
    !details.isMainFrame ||
    details.mediaTypes?.length !== 1 ||
    details.mediaTypes[0] !== 'video'
  )
    return reply(false)
  pending.delete(page)
  const { tab, desktop, until } = ticket
  reply(
    Boolean(
      performance.now() <= until &&
        tab.covered &&
        tab.view.webContents === page &&
        tab.parent &&
        !tab.parent.isDestroyed() &&
        !desktop.isDestroyed(),
    ),
  )
}
module.exports = { start, revoke, permission, handles }
