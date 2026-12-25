// SPDX-License-Identifier: GPL-3.0-or-later
// Review of the working tree in the fixture repository, where sample.md has changed.
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
module.exports = async ({ js, wait, click, count, button, command, state, dir }) => {
  const extra = path.join(dir, 'z.md')
  const list = "[...document.querySelectorAll('.review .file-list button')]"
  const chosen = "document.querySelector('.review .file-list .highlight')?.innerText"
  const comments = "document.querySelector('.review-head button[aria-expanded]').innerText"
  const scope = "document.querySelector('select[aria-label=History]')"
  const status = "document.querySelector('.review-notes [role=status]')?.innerText"
  const key = (key, extras = {}) =>
    js(
      'document.activeElement.dispatchEvent(new KeyboardEvent("keydown",' +
        JSON.stringify({ key, bubbles: true, cancelable: true, ...extras }) +
        '))',
    )
  const write = async (text) => {
    await count('.review-notes textarea', 1)
    await js(`{
      const field = document.activeElement
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(field, ${JSON.stringify(text)})
      field.dispatchEvent(new Event('input', { bubbles: true }))
    }`)
    await wait('!document.querySelector(".review-notes button").disabled')
    await key('Enter', { ctrlKey: true })
    await count('.review-notes textarea', 0)
  }
  fs.writeFileSync(extra, 'Extra file\n')
  await click('Refresh changes')
  await wait(list + '.length===2')
  assert.deepEqual(await js(list + ".map(x=>x.innerText.replace(/\\s+/g,' ').trim())"), [
    'M sample.md',
    '? z.md',
  ])
  await js(list + '[1].click()')
  // Refresh keeps the file even when its position changes.
  const before = path.join(dir, 'a.md')
  fs.writeFileSync(before, 'Earlier file\n')
  await click('Refresh changes')
  await wait(list + '.length===3')
  assert.match(await js(chosen), /z\.md/)
  fs.unlinkSync(before)
  await js("document.querySelector('.review .diff').focus()")
  await key('n')
  await wait("document.querySelector('.review .diff .selected')?.innerText.includes('Extra file')")
  await key('c')
  await write('on z')
  await wait(comments + "==='Comments · 1'")
  // Escape discards the comment first and closes Review the second time.
  await wait("document.activeElement.classList.contains('diff')")
  await key('c')
  await count('.review-notes textarea', 1)
  await key('Escape')
  await count('.review-notes textarea', 0)
  await count('.review', 1)
  await wait("document.activeElement.classList.contains('diff')")
  await key('Escape')
  await count('.review', 0)
  await click('Toggle Code Review')
  await wait(chosen + "?.includes('z.md')")
  await js(list + ".find(x=>x.innerText.includes('sample.md')).click()")
  await button('File comment')
  await write('on sample')
  await wait(comments + "==='Comments · 2'")

  // The agent removes z.md. Sending without Refresh must not quote the old diff.
  fs.unlinkSync(extra)
  const { clipboard } = require('electron')
  const { writeText } = clipboard
  let feedback
  clipboard.writeText = (text) => {
    feedback = text
  }
  try {
    await button('Send · 2')
    await wait(status + "==='Feedback copied · Obsolete comments removed: 1'")
  } finally {
    clipboard.writeText = writeText
  }
  assert.match(feedback, /1\. sample\.md · Whole file\nFeedback:\non sample\n$/)
  assert.ok(!feedback.includes('on z'))
  await wait(list + '.length===1')
  await button('Comments · 1')
  await button('Delete')
  await wait(comments + "==='Comments · 0'")
  await button('Comments · 0')

  // Another pane keeps its own Review, and this one keeps its commit.
  await js(
    `{const s=${scope};s.selectedIndex=1;s.dispatchEvent(new Event('change',{bubbles:true}))}`,
  )
  await wait("document.querySelector('.review .diff')?.innerText.includes('Review this line')")
  const commit = await js(scope + '.value')
  assert.match(await js(scope + '.title'), /^[0-9a-f]{40}\nAdd sample text$/)
  const space = () => state().spaces.find((w) => w.id === state().current)
  const pane = space().focus
  await command({ op: 'split', pane, direction: 'vertical' })
  await count('.pane', 2)
  await js("document.querySelector('.pane.focused .tab.is-active [role=tab]').click()")
  await count('.review', 1)
  assert.equal(await js(scope + '.value'), commit)
  const second = space().focus
  assert.notEqual(second, pane)
  await click('Toggle Code Review')
  await count('.review', 2)
  await js(`document.querySelector('[data-pane="${second}"] [aria-label="Back to previous tab"]').click()`)
  await count('.review', 1)
  const leaves = (n) => (n.kind === 'leaf' ? [n] : [...leaves(n.first), ...leaves(n.second)])
  const { active } = leaves(space().root).find((n) => n.id === second).content
  await command({ op: 'close', id: active })
  await count('.pane', 1)
  await click('Back to previous tab')
  await count('.review', 0)
  await click('Toggle Code Review')
  await wait("document.querySelector('.review .diff')?.innerText.includes('Review this line')")
  assert.equal(await js(scope + '.value'), commit)
  await js(
    `{const s=${scope};s.selectedIndex=0;s.dispatchEvent(new Event('change',{bubbles:true}))}`,
  )
  await wait("document.querySelector('.review .diff')?.innerText.includes('Working tree change')")
  console.log('Review kept its place per pane, followed the current diff and took its shortcuts')
}
