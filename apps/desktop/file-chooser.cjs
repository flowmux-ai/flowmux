// SPDX-License-Identifier: GPL-3.0-or-later
// Page file choosers, answered by the user or by the CLI as in the original
// browser. Chromium reports them through the DevTools protocol only.
const fs = require('node:fs')
const path = require('node:path')
const { randomUUID } = require('node:crypto')

// Automated selection must stay inside an explicit directory scope.
function scoped(paths, root, multiple) {
  if (!Array.isArray(paths) || !paths.length || (!multiple && paths.length !== 1))
    throw Error('file chooser selection count does not match the input')
  if (typeof root !== 'string')
    throw Error('automated file selection requires an explicit --root directory scope')
  if (!path.isAbsolute(root)) throw Error('file scope must be absolute')
  const base = fs.realpathSync.native(root)
  if (!fs.statSync(base).isDirectory()) throw Error('file scope must be a directory')
  return paths.map((item) => {
    if (typeof item !== 'string' || !path.isAbsolute(item))
      throw Error('file chooser paths must be absolute UTF-8 paths')
    const file = fs.realpathSync.native(item)
    const inside = path.relative(base, file)
    if (!inside || inside.startsWith('..') || path.isAbsolute(inside))
      throw Error('selected file is outside the explicit directory scope')
    if (!fs.statSync(file).isFile()) throw Error('this file chooser requires regular files')
    fs.closeSync(fs.openSync(file, 'r'))
    return file
  })
}

// Native dialogs filter by extension, not by the input's MIME accept list.
// All Files stays available, so a type missing here never blocks a choice.
const groups = {
  image: ['png', 'jpg', 'jpeg', 'gif', 'webp', 'avif', 'bmp', 'svg', 'ico', 'heic', 'tif', 'tiff'],
  audio: ['mp3', 'wav', 'ogg', 'oga', 'opus', 'm4a', 'aac', 'flac', 'weba'],
  video: ['mp4', 'm4v', 'webm', 'mov', 'mkv', 'avi', 'ogv'],
  text: ['txt', 'md', 'csv', 'tsv', 'html', 'htm', 'css', 'js', 'json', 'xml'],
}
const exact = {
  'image/jpeg': ['jpg', 'jpeg'],
  'image/svg+xml': ['svg'],
  'text/plain': ['txt'],
  'text/markdown': ['md'],
}
function filters(accept) {
  const extensions = new Set()
  for (const token of String(accept ?? '').split(',')) {
    const type = token.trim().toLowerCase()
    const subtype = /^[a-z]+\/([a-z0-9]+)$/.exec(type)?.[1]
    if (/^\.[a-z0-9_-]+$/.test(type)) extensions.add(type.slice(1))
    else if (type.endsWith('/*')) groups[type.slice(0, -2)]?.forEach((e) => extensions.add(e))
    else if (exact[type] || subtype) (exact[type] || [subtype]).forEach((e) => extensions.add(e))
  }
  if (!extensions.size) return undefined
  return [
    { name: 'Accepted Files', extensions: [...extensions] },
    { name: 'All Files', extensions: ['*'] },
  ]
}

function fileChooser(wc, show, report) {
  const driver = wc.debugger
  let current = null
  let opening
  function clear() {
    opening = undefined
    if (current) report(current, 'cancelled')
    current = null
  }
  const call = (method, params) => driver.sendCommand(method, params)
  async function finish(chooser, files) {
    if (current !== chooser) return
    current = null
    try {
      if (wc.isDestroyed() || !driver.isAttached()) throw Error('File chooser closed')
      if (files) await call('DOM.setFileInputFiles', { files, backendNodeId: chooser.node })
      else {
        const { object } = await call('DOM.resolveNode', { backendNodeId: chooser.node })
        await call('Runtime.callFunctionOn', {
          objectId: object.objectId,
          functionDeclaration: "function(){this.dispatchEvent(new Event('cancel',{bubbles:true}))}",
        })
      }
      report(chooser, files ? 'selected' : 'cancelled', files)
    } catch (e) {
      report(chooser, 'failed')
      throw e
    }
  }
  async function opened(request) {
    clear()
    const { mode, backendNodeId } = request
    if (backendNodeId == null) return
    opening = request
    const { object } = await call('DOM.resolveNode', { backendNodeId })
    const { result } = await call('Runtime.callFunctionOn', {
      objectId: object.objectId,
      functionDeclaration: 'function(){return [this.webkitdirectory, String(this.accept)]}',
      returnByValue: true,
    })
    // Start from the input's current file, as GTK passes the selected file.
    let file
    try {
      const selected = await call('Runtime.callFunctionOn', {
        objectId: object.objectId,
        functionDeclaration: 'function(){return this.files && this.files[0] || null}',
      })
      if (selected.result?.objectId)
        file = (await call('DOM.getFileInfo', { objectId: selected.result.objectId })).path
    } catch {}
    if (opening !== request) return
    let origin = 'Unknown'
    try {
      origin = new URL(wc.getURL()).origin
    } catch {}
    // One chooser at a time, as in GTK. A newer request replaces the older.
    const chooser = {
      id: randomUUID(),
      multiple: mode === 'selectMultiple',
      directories: result.value?.[0] === true,
      filters: filters(result.value?.[1]),
      file: file || undefined,
      source: 'Choose files — top-level page: ' + origin,
      node: backendNodeId,
    }
    current = chooser
    report(chooser, 'waiting')
    // null: the user cancelled the native picker. undefined: leave it for the CLI.
    try {
      const files = await show(chooser)
      if (files !== undefined) await finish(chooser, files)
    } catch (error) {
      if (current === chooser) clear()
      throw error
    }
  }
  try {
    driver.attach('1.3')
  } catch {
    // Another client owns the protocol. Chromium keeps its native chooser.
    return null
  }
  driver.on('detach', clear)
  driver.on('message', (_event, method, params) => {
    if (method === 'Page.fileChooserOpened')
      opened(params).catch((e) => console.warn('file chooser:', e.message))
    if (
      method === 'Page.frameNavigated' &&
      (!params.frame.parentId || params.frame.id === opening?.frameId)
    )
      clear()
    if (
      (method === 'Page.frameDetached' || method === 'Page.navigatedWithinDocument') &&
      params.frameId === opening?.frameId
    )
      clear()
  })
  call('Page.enable')
    .then(() => call('Page.setInterceptFileChooserDialog', { enabled: true }))
    .catch((e) => console.warn('file chooser interception:', e.message))
  return {
    clear,
    async control(action) {
      if (action?.op === 'select' || action?.op === 'cancel') {
        const chooser = current
        if (!chooser || chooser.id !== action.id)
          throw Error('file chooser not found or its ID is stale')
        // ponytail: folder uploads use the native picker; add when CDP reports folder mode.
        if (action.op === 'select' && chooser.directories)
          throw Error('automated folder uploads are not supported; use the native picker')
        const files =
          action.op === 'select' ? scoped(action.paths, action.root, chooser.multiple) : null
        await finish(chooser, files)
      } else if (action?.op !== 'status') throw Error('Unknown file chooser action')
      const chooser = current && {
        id: current.id,
        multiple: current.multiple,
        directories: current.directories,
        source: current.source,
        selection_requires_scope: true,
      }
      return { file_chooser: chooser || null }
    },
  }
}
module.exports = fileChooser
module.exports.filters = filters
