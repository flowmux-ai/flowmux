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
    const press = (label) =>
      js(
        "[...document.querySelectorAll('.release-banner button')].find(b=>b.innerText===" +
          JSON.stringify(label) +
          ').click()',
      )
    if (process.env.FLOWMUX_TEST_USER_COPY) {
      await press('Update')
      await wait("document.querySelector('.release-banner').innerText.includes('42%')")
      await wait("document.querySelector('.release-banner progress')?.value === 42")
      await capture('update-downloading')
      await wait("document.querySelector('.release-banner').innerText.includes('Installing update')")
      await wait("document.querySelector('.release-banner').innerText.includes('9.9.9 is installed')")
      await capture('update-installed')
      await openOptions()
      await capture('update-installed-options')
      assert.match(await js("document.querySelector('.opt-Update').innerText"), /Quit and reopen Flowmux/)
      await press('Dismiss')
      await count(banner, 0)
      console.log('In-app download, progress and restart notice passed')
      return
    }
    await press('Update')
    await wait("document.body.innerText.includes('Opened the verified installer at fixture-new.deb')")
    await press('Not now')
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
    assert.equal(fs.readFileSync(path.join(profile, 'opened.txt'), 'utf8'), url)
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
    // No signed package for this one, so the banner falls back to the release page.
    await js(
      "[...document.querySelectorAll('.release-banner button')].find(b=>b.innerText==='Open release page').click()",
    )
    await wait("!document.querySelector('.update-rows button').disabled")
    await count('.opt-Update .warning', 0)
    assert.equal(
      await js("document.querySelector('.opt-Update').innerText.includes('Download and install')"),
      false,
    )
    console.log('Persistent skip, unavailable server, retry and strictly newer version passed')
  }
}
