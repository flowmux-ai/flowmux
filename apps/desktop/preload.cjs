// SPDX-License-Identifier: GPL-3.0-or-later
const { contextBridge, ipcRenderer, webUtils } = require('electron')
contextBridge.exposeInMainWorld('flowmux', {
  platform: process.platform,
  commandPrompt: process.platform === 'win32'
    ? (process.env.SystemRoot || 'C:\\Windows') + '\\System32\\cmd.exe'
    : undefined,
  pathForFile(file) {
    return webUtils.getPathForFile(file)
  },
  service(request) {
    return ipcRenderer.invoke('desktop:service', request)
  },
  start(fn) {
    ipcRenderer.on('desktop:event', (_, value) => fn(value))
    ipcRenderer.send('desktop:start')
  },
  send(message) {
    ipcRenderer.send('desktop:command', message)
  },
  review(id, commit) {
    return ipcRenderer.invoke('desktop:review', id, commit)
  },
  paste() {
    ipcRenderer.send('desktop:paste')
  },
  copy(text) {
    ipcRenderer.send('desktop:copy', text)
  },
})
