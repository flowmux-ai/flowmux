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
