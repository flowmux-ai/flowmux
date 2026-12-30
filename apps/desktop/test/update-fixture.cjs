// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
module.exports = () => {
  let calls = 0
  return {
    sourceRoot: process.env.FLOWMUX_TEST_SOURCE_BUILD ? process.env.FLOWMUX_DESKTOP_PROFILE : undefined,
    installer: {
      available: ({target}) => target === '9.9.9',
      inApp: !!process.env.FLOWMUX_TEST_USER_COPY,
      async run(release, progress) {
        if (!process.env.FLOWMUX_TEST_USER_COPY) return release ? 'fixture-new.deb' : 'fixture-old.deb'
        for (const percent of [42, 100]) {
          progress(percent)
          await new Promise((resolve) => setTimeout(resolve, 700))
        }
        return { installed: release.target }
      },
    },
    async fetch() {
      calls++
      if (calls === 2) return { ok: false, status: 503 }
      const tag = calls <= 3 ? 'v9.9.9' : 'v9.10.0'
      return {
        ok: true,
        status: 200,
        url: 'https://github.com/flowmux-ai/flowmux/releases/tag/' + tag,
        headers: new Headers(),
      }
    },
    open(url) {
      fs.appendFileSync(path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'opened.txt'), url + '\n')
    },
  }
}
