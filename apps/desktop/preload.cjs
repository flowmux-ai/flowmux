// SPDX-License-Identifier: GPL-3.0-or-later
const { contextBridge, ipcRenderer, webUtils } = require('electron')
// Start the PTY while Chromium loads the UI and fonts. Replay settings,
// layout and early shell output in arrival order once React attaches.
const pending = []
let receive = value => pending.push(value)
ipcRenderer.on('desktop:event', (_, value) => receive(value))
ipcRenderer.send('desktop:start')

contextBridge.exposeInMainWorld('flowmux', {
  platform: process.platform,
  commandPrompt: process.platform === 'win32'
    ? (process.env.SystemRoot || 'C:\\Windows') + '\\System32\\cmd.exe'
    : undefined,
  pathForFile(file) {
    return webUtils.getPathForFile(file)
  },
  service(request) {
    return ipcRenderer.invoke('desktop:service', request).catch((e) => {
      // Electron puts the channel in front of the message that the user reads.
      throw Error(e.message.replace(/^Error invoking remote method 'desktop:service': Error: /, ''))
    })
  },
  start(fn) {
    receive = fn
    for (const event of pending) fn(event)
    pending.length = 0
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
