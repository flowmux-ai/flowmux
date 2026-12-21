// SPDX-License-Identifier: GPL-3.0-or-later
const { spawn } = require('node:child_process')
const { killTree } = require('./cline.cjs')
const { previewBytes } = require('./project.cjs')

const running = new Map()
function stop(id) {
  const job = running.get(id)
  if (job && !job.stopped) {
    job.stopped = true
    return killTree(job.child)
  }
}
function prune(tabs) {
  for (const id of running.keys()) if (!tabs.has(id)) stop(id)
}
async function command(id, cwd, text) {
  if (running.has(id)) throw Error('A check is already running.')
  const start = Date.now()
  const child = spawn(text, { cwd, shell: true, windowsHide: true, detached: process.platform !== 'win32',
    stdio: ['ignore', 'pipe', 'pipe'], env: require('./chat.cjs').chatEnv('check') })
  const job = { child }
  running.set(id, job)
  let output = ''
  const timer = setTimeout(() => stop(id), 10 * 60 * 1000)
  try {
    for (const stream of [child.stdout, child.stderr])
      stream.setEncoding('utf8').on('data', chunk => { output = (output + chunk).slice(-32768) })
    const [code] = await require('node:events').once(child, 'close')
    return { command: text, output, elapsed_ms: Date.now() - start, exit_code: code, stopped: !!job.stopped }
  } finally {
    clearTimeout(timer)
    running.delete(id)
  }
}
function compare(a, b) {
  if (a.length !== b.length) throw Error('Choose images of the same dimensions.')
  const diff = Buffer.alloc(a.length)
  let count = 0
  for (let i = 0; i < a.length; i += 4) {
    if (a.readUInt32LE(i) === b.readUInt32LE(i)) continue
    count++
    diff.writeUInt32LE(0xffef5166, i)
  }
  return { diff, count }
}
async function images(win) {
  const { nativeImage, dialog } = require('electron')
  const start = Date.now()
  const list = []
  let size
  for (const title of ['Before PNG', 'After PNG']) {
    const selection = await dialog.showOpenDialog(win, { title, properties: ['openFile'],
      filters: [{ name: 'PNG', extensions: ['png'] }] })
    if (selection.canceled) return
    const png = await previewBytes(selection.filePaths[0], 5 * 1024 * 1024, 'Each PNG must be at most 5 MiB.')
    const { width, height, type } = require('./dist/image-size.cjs').imageSize(png)
    if (type !== 'png' || width * height > 16 * 1024 * 1024) throw Error('Choose a PNG up to 16 megapixels.')
    if (size && (size.width !== width || size.height !== height)) throw Error('Choose images of the same dimensions.')
    size = { width, height }
    const bitmap = nativeImage.createFromBuffer(png).toBitmap()
    if (bitmap.length !== width * height * 4) throw Error('Invalid PNG')
    list.push(bitmap)
  }
  const { diff, count } = compare(...list)
  const image = nativeImage.createFromBitmap(diff, size)
  return { command: 'PNG comparison', output: count + ' changed pixels', exit_code: count ? 1 : 0,
    elapsed_ms: Date.now() - start, diff: image.resize({ [size.width >= size.height ? 'width' : 'height']: Math.min(720, Math.max(size.width, size.height)) }).toDataURL() }
}
module.exports = { command, compare, images, stop, prune }
