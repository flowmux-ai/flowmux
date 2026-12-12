// SPDX-License-Identifier: GPL-3.0-or-later
const { contextBridge, ipcRenderer } = require('electron')
contextBridge.exposeInMainWorld('flowmux', {
  platform: process.platform,
  start(fn) {
    ipcRenderer.on('desktop:event', (_, value) => fn(value))
    ipcRenderer.send('desktop:start')
  },
  send(message) {
    ipcRenderer.send('desktop:command', message)
  },
  review(id) {
    return ipcRenderer.invoke('desktop:review', id)
  },
  paste() {
    ipcRenderer.send('desktop:paste')
  },
  copy(text) {
    ipcRenderer.send('desktop:copy', text)
  },
})
