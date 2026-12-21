// SPDX-License-Identifier: GPL-3.0-or-later
// Legacy flowmux-md-viewer CLI. Reuse the desktop's offline Markdown renderer.
const fs = require('node:fs')
const { app, BrowserWindow, shell } = require('electron')
const { webUrl } = require('./github-links.cjs')
const { parseArgs } = require('node:util')

module.exports = async (args) => {
  const { values, positionals } = parseArgs({
    args, allowPositionals: true,
    options: {
      help: { type: 'boolean', short: 'h' },
      width: { type: 'string', default: '900' },
      height: { type: 'string', default: '700' },
      zoom: { type: 'string', default: '1' },
      font: { type: 'string' },
      'render-png': { type: 'string' },
      watch: { type: 'boolean' },
      'no-watch': { type: 'boolean' },
    },
  })
  if (values.help) {
    console.log('flowmux-md-viewer [--font FAMILY] [--zoom SCALE] [--width PX] [--height PX] [--watch | --no-watch] [--render-png FILE] DOCUMENT')
    return app.quit()
  }
  if (positionals.length !== 1) throw Error('Expected one Markdown document')
  const [file] = positionals
  const width = Number(values.width), height = Number(values.height), zoom = Number(values.zoom)
  if (![width, height].every((n) => Number.isInteger(n) && n > 0 && n <= 8192) ||
      !(zoom >= 0.25 && zoom <= 5)) throw Error('Invalid size or zoom')
  const png = values['render-png']
  const win = new BrowserWindow({
    show: false, width, height, useContentSize: true, autoHideMenuBar: true,
    webPreferences: { sandbox: true, contextIsolation: true, nodeIntegration: false, backgroundThrottling: false },
  })
  const wc = win.webContents
  wc.setWindowOpenHandler(() => ({ action: 'deny' }))
  wc.on('will-navigate', (e) => {
    e.preventDefault()
    const url = webUrl(e.url)
    if (url && !png) shell.openExternal(url).catch(console.error)
  })
  const render = async () => {
    const stat = fs.statSync(file)
    if (!stat.isFile() || stat.size > 1024 * 1024)
      throw Error('Expected a Markdown document up to 1 MiB')
    const text = fs.readFileSync(file, 'utf8')
    await win.loadURL('flowmux-doc://preview/markdown.html')
    wc.setZoomFactor(zoom)
    const font = values.font || process.env.FLOWMUX_MD_VIEWER_FONT || ''
    await wc.executeJavaScript(`(async () => {
      document.body.style.fontFamily = ${JSON.stringify(font)}
      window.dispatchEvent(new MessageEvent('message', { source: window, data: ${JSON.stringify(text)} }))
      const diagrams = document.querySelector('script[src$="/editor/markdown.js"]')
      if (diagrams) {
        await new Promise((resolve, reject) => { diagrams.onload = resolve; diagrams.onerror = reject })
        await window.flowmuxMarkdownReady
      }
      await document.fonts.ready
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    })()`)
  }
  await render()
  if (png) {
    const image = await win.capturePage(undefined, { stayHidden: true })
    if (image.isEmpty()) throw Error('Could not render document')
    fs.writeFileSync(png, image.toPNG())
    return app.quit()
  }
  win.show()
  if (!values['no-watch']) {
    const refresh = () => render().catch((err) => console.error(err.message))
    fs.watchFile(file, { interval: 500 }, refresh)
    win.once('closed', () => fs.unwatchFile(file, refresh))
  }
}
