// SPDX-License-Identifier: GPL-3.0-or-later
const fs = require('node:fs')
const path = require('node:path')
const assert = require('node:assert/strict')
module.exports = async ({ js, wait, click, count, capture }) => {
  const profile = process.env.FLOWMUX_DESKTOP_PROFILE
  const banner = '.release-banner'
  const openOptions = async () => {
    await click('Options')
    await wait(
      "Array.from(document.querySelectorAll('.opt-nav button')).some(b=>b.innerText.trim()==='Update')",
    )
    await js(
      "Array.from(document.querySelectorAll('.opt-nav button')).find(b=>b.innerText.trim()==='Update').click()",
    )
    await wait("document.querySelector('.update-rows [role=status]')?.innerText.includes('9.9.9')")
  }
  if (!process.env.FLOWMUX_TEST_REOPEN) {
    await count(banner, 1)
    await wait("document.querySelector('.release-banner').innerText.includes('9.9.9')")
    await capture('update-banner')
    await js("document.querySelector('.release-banner button:first-child').click()")
    await js("document.querySelector('.release-banner button:last-child').click()")
    await count(banner, 0)
    assert.deepEqual(JSON.parse(fs.readFileSync(path.join(profile, 'ignored-update.json'))), {
      version: '9.9.9',
    })
    await openOptions()
    await capture('update-settings')
    if (process.env.FLOWMUX_TEST_SOURCE_BUILD) {
      fs.writeFileSync(path.join(profile, 'install.sh'), 'echo "==> compiling"\nsleep 1\n')
      const dialog = require('electron').dialog
      const original = dialog.showMessageBox
      dialog.showMessageBox = async () => ({ response: 1 })
      try {
        await js("Array.from(document.querySelectorAll('.opt-Update button')).find(b=>b.innerText.startsWith('Build and install')).click()")
        await wait("document.querySelector('.opt-Update').innerText.includes('compiling')")
        await wait("document.querySelector('.opt-Update').innerText.includes('Fully restart')")
      } finally { dialog.showMessageBox = original }
    }
    for (const [label, file] of [
      ['Download and install…', 'fixture-new.deb'],
      ['Roll back from file…', 'fixture-old.deb'],
    ]) {
      await js(
        "[...document.querySelectorAll('.opt-Update button')].find(b=>b.innerText===" +
          JSON.stringify(label) +
          ').click()',
      )
      await wait(
        "document.querySelector('.opt-Update p[role=status]')?.innerText.includes(" +
          JSON.stringify(file) +
          ')',
      )
    }
    await js("document.querySelector('.update-rows button+button').click()")
    await wait("!document.querySelector('.update-rows button').disabled")
    const url = 'https://github.com/flowmux-ai/flowmux/releases/tag/v9.9.9\n'
    assert.equal(fs.readFileSync(path.join(profile, 'opened.txt'), 'utf8'), url + url)
    console.log('Startup, both release actions and skip passed')
  } else {
    await openOptions()
    await count(banner, 0)
    await click('Refresh available updates')
    await wait("document.querySelector('.opt-Update .warning')?.innerText.includes('503')")
    await count(banner, 0)
    const options = await js("document.querySelector('.opt-Update').innerText")
    assert.doesNotMatch(options, /Download and install/)
    assert.match(options, /Roll back from file/)
    assert.match(options, /Open release page/)
    await click('Refresh available updates')
    await wait("document.querySelector('.opt-Update').innerText.includes('Download and install')")
    await count(banner, 0)
    await click('Refresh available updates')
    await wait("document.querySelector('.update-rows [role=status]')?.innerText.includes('9.10.0')")
    await wait("document.querySelector('.release-banner')?.innerText.includes('9.10.0')")
    await count('.opt-Update .warning', 0)
    assert.equal(
      await js("document.querySelector('.opt-Update').innerText.includes('Download and install')"),
      false,
    )
    console.log('Persistent skip, unavailable server, retry and strictly newer version passed')
  }
}
