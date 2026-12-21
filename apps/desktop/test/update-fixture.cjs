// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
module.exports = () => {
  let calls = 0
  return {
    sourceRoot: process.env.FLOWMUX_TEST_SOURCE_BUILD ? process.env.FLOWMUX_DESKTOP_PROFILE : undefined,
    installer: {
      available: ({target}) => target === '9.9.9',
      run(release) {
        return release ? 'fixture-new.deb' : 'fixture-old.deb'
      },
    },
    async fetch() {
      calls++
      if (calls === 2) return { ok: false, status: 503 }
      return { ok: true, json: async () => ({ tag_name: calls <= 3 ? 'v9.9.9' : 'v9.10.0' }) }
    },
    open(url) {
      fs.appendFileSync(path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'opened.txt'), url + '\n')
    },
  }
}
