// SPDX-License-Identifier: GPL-3.0-or-later
// Runs only in the sandboxed browser page. The built-in Electron prompt
// throws, and native message boxes would block interaction with other tabs.
// Preserve synchronous DOM return values without exposing an IPC channel.
const { contextBridge, ipcRenderer } = require('electron')
const ask = (kind, message, initial = '') =>
  ipcRenderer.sendSync(
    'browser:dialog',
    kind,
    String(message).slice(0, 65536),
    String(initial).slice(0, 65536),
  )

contextBridge.executeInMainWorld({
  func: () => {
    delete window.alert
    delete window.confirm
    delete window.prompt
  },
})
contextBridge.exposeInMainWorld('alert', (message = '') => {
  ask('alert', message)
})
contextBridge.exposeInMainWorld('confirm', (message = '') => ask('confirm', message) !== null)
contextBridge.exposeInMainWorld('prompt', (message = '', initial = '') =>
  ask('prompt', message, initial),
)

// Connect after commit, without waiting for blocking scripts and images.
// Keep load capture for srcdoc, initial documents and frame tree changes.
function linkDialogs(path) {
  const watched = new WeakSet()
  const defaults = { alert: window.alert, confirm: window.confirm, prompt: window.prompt }
  const connect = (element) => {
    if (element?.localName !== 'iframe' || element.hasAttribute('sandbox')) return
    const doc = element.contentDocument
    if (!doc || watched.has(doc)) return
    const child = doc.defaultView
    if (!child || child.origin !== window.origin || child.origin === 'null') return
    watched.add(doc)
    for (const [name, ask] of Object.entries(defaults)) {
      const descriptor = Object.getOwnPropertyDescriptor(child, name)
      if (
        descriptor?.writable &&
        typeof descriptor.value === 'function' &&
        Function.prototype.toString.call(descriptor.value) ===
          'function ' + name + '() { [native code] }'
      )
        child[name] = ask
    }
    if (path) return
    doc.addEventListener('load', loaded, true)
    for (const nested of doc.querySelectorAll('iframe')) connect(nested)
  }
  const loaded = (event) => {
    if (event.isTrusted) connect(event.target)
  }
  if (!path) return document.addEventListener('load', loaded, true)
  // A child may have navigated or moved since the main process saw it.
  let child = window
  for (const index of path) {
    child = child.frames[index]
    if (
      !child ||
      child.origin !== window.origin ||
      !child.frameElement ||
      child.frameElement.hasAttribute('sandbox')
    )
      return
  }
  connect(child.frameElement)
}
contextBridge.executeInMainWorld({ func: linkDialogs })
ipcRenderer.on('browser:frame-committed', (_event, path) => {
  try {
    contextBridge.executeInMainWorld({ func: linkDialogs, args: [path] })
  } catch {
    // The frame was detached or became cross-origin. Ignore the stale path.
  }
})
