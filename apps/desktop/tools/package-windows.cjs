// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs/promises')
const { resolve, sep } = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')

// Packager uses promise-based rename for the extracted tree, EXE and final folder.
// A Windows scanner can hold any of them briefly after extraction or resource edits.
module.exports = async function packageWindows(packager, options, temp) {
  const root = resolve(temp, 'electron-packager') + sep
  const rename = fs.rename
  // Limit the workaround to this standalone build process and its private staging tree.
  fs.rename = async (from, to) => {
    if (typeof from !== 'string' || !from.startsWith(root)) return rename(from, to)
    for (let attempt = 0; ; attempt++) {
      try {
        return await rename(from, to)
      } catch (error) {
        if (!['EPERM', 'EACCES', 'EBUSY'].includes(error.code)) throw error
        if (attempt === 6)
          throw Error(
            `Windows blocked rename from "${from}" to "${to}" (${error.code}) after 6 retries. ` +
              'Check write access to the temporary and output folders.',
            { cause: error },
          )
        if (!attempt) console.warn(`Windows blocked rename of "${from}" (${error.code}). Retrying...`)
        await delay(100 * 2 ** attempt)
      }
    }
  }
  try {
    return await packager({ ...options, tmpdir: temp })
  } finally {
    fs.rename = rename
  }
}
