// SPDX-License-Identifier: GPL-3.0-or-later
const { lstat } = require('node:fs/promises')
const image = /\.(png|jpe?g|webp|gif)$/i
async function signature(file) {
  if (!image.test(file)) return null
  const s = await lstat(file, { bigint: true }).catch(() => null)
  if (!s?.isFile()) return null
  return [s.dev, s.ino, s.size, s.mtimeNs, s.ctimeNs].join('-')
}
// A live chat may recall its own unchanged images. Never grant paths from persisted
// history or the renderer. Other file references remain single-use.
function attachments() {
  const tabs = new Map()
  function put(id, files) {
    const choices = tabs.get(id) || new Map()
    for (const [file, stamp] of files) {
      choices.delete(file)
      choices.set(file, stamp)
      if (choices.size > 256) choices.delete(choices.keys().next().value)
    }
    tabs.set(id, choices)
  }
  return {
    async select(id, paths) {
      const selected = paths.slice(0, 12)
      const previous = tabs.get(id) || new Map()
      tabs.set(id, previous)
      const stamps = await Promise.all(selected.map(signature))
      if (tabs.get(id) !== previous) return []
      put(
        id,
        selected.map((file, i) => [file, stamps[i]]),
      )
      return selected
    },
    async check(id, files) {
      if (!Array.isArray(files) || files.length > 12) throw Error('Select files again')
      if (!files.length) return
      const choices = tabs.get(id)
      const rows = files.map((file) => [file, choices?.get(file)])
      if (rows.some(([, stamp]) => stamp === undefined)) throw Error('Select files again')
      const valid = await Promise.all(
        rows.map(async ([file, stamp]) => stamp === null || stamp === (await signature(file))),
      )
      if (valid.includes(false) || rows.some(([file, stamp]) => tabs.get(id)?.get(file) !== stamp))
        throw Error('Select files again')
    },
    use(id, files, child) {
      const choices = tabs.get(id)
      if (child && files.length)
        put(
          child,
          files.map((file) => [file, choices.get(file)]),
        )
      for (const file of files) if (child || !choices?.get(file)) choices?.delete(file)
    },
    clear(id) {
      tabs.delete(id)
    },
    prune(open) {
      for (const id of tabs.keys()) if (!open.has(id)) tabs.delete(id)
    },
  }
}
module.exports = { attachments }
