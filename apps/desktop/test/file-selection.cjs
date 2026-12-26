// SPDX-License-Identifier: GPL-3.0-or-later
const assert = require('node:assert/strict')
const { shell } = require('electron')
const fs = require('node:fs')
const path = require('node:path')

module.exports = async ({ js, wait, count, key, capture, root, dir }) => {
  const rows = "Array.from(document.querySelectorAll('.file-row'))"
  const selected = '.file-row[aria-pressed=true]'
  const cut = '.file-row[data-cut]'
  // windows.cjs covers Control on macOS, where it also works.
  const ctrl = process.platform === 'darwin' ? { metaKey: true } : { ctrlKey: true }
  const shift = { shiftKey: true }
  const pick = async (name, modifiers = {}) => {
    const button = rows + '.find(x=>x.innerText.trim()===' + JSON.stringify(name) + ')'
    await wait(button + '!=null')
    await js(
      button +
        ".dispatchEvent(new MouseEvent('click'," +
        JSON.stringify({ detail: 1, bubbles: true, ...modifiers }) +
        '))',
    )
    await wait('document.activeElement===' + button)
  }
  const read = (file) => fs.readFileSync(file, 'utf8')
  const bounds = {}
  const scene = async (name) => {
    await capture(name)
    if (!process.env.FLOWMUX_CAPTURE) return
    bounds[name] = await js(`Array.from(document.querySelectorAll(
      '.project-panel, .file-heading, .file-row, .file-status, .file-status button'
    ), el => {
      const r = el.getBoundingClientRect()
      return [el.className, el.classList.contains('file-row') ? el.innerText.trim() : '',
        el.getAttribute('aria-pressed'), el.hasAttribute('data-focused'),
        getComputedStyle(el).opacity, ...[r.x, r.y, r.width, r.height].map(Math.round)]
    })`)
  }
  await wait("document.activeElement.innerText.trim()==='문서.md'")
  await key('ArrowDown', shift)
  await count(selected, 2)
  await key('ArrowUp', shift)
  await count(selected, 1)
  await pick('notes.md', ctrl)
  await count(selected, 2)
  await key('c', ctrl)
  await key('v', ctrl)
  await count('.file-row', 5)
  assert.deepEqual(await js(rows + '.map(el=>el.innerText.trim())'), [
    '자료',
    '문서.md',
    'notes copy.md',
    'notes.md',
    '문서.md',
  ])
  assert.equal(await js(rows + '.every(el=>el.getBoundingClientRect().height >= 28)'), true)
  assert.equal(read(path.join(root, '문서.md')), 'First file')
  assert.equal(read(path.join(root, 'notes copy.md')), 'Second file')
  await wait("document.activeElement.innerText.trim()==='notes.md'")
  await pick('notes copy.md')
  await pick('notes.md', shift)
  await count(selected, 2)
  await key('x', ctrl)
  await count(cut, 2)
  assert.equal(
    await js("getComputedStyle(document.querySelector('.file-row[data-cut]')).opacity"),
    '0.45',
  )
  await scene('files-cut')
  await pick('자료')
  // Stop between items. Completed files must not be pasted again on retry.
  const { link } = fs.promises
  let moved = 0
  try {
    fs.promises.link = async (source, dest) => {
      if (path.dirname(dest) === dir && ++moved === 2) throw Error('Blocked second file')
      return link(source, dest)
    }
    await key('v', ctrl)
    await wait("document.querySelector('.file-status')?.innerText.includes('Blocked second file')")
    await count(cut, 1)
    await count('.file-row[data-depth="1"]', 2)
  } finally {
    fs.promises.link = link
  }
  await key('v', ctrl)
  await count(cut, 0)
  await count('.file-row[data-depth="1"]', 3)
  for (const name of ['notes.md', 'notes copy.md']) {
    assert.equal(fs.existsSync(path.join(root, name)), false)
    assert.equal(read(path.join(dir, name)), 'Second file')
  }
  await wait("document.activeElement.innerText.trim()==='자료'")
  await key('c', ctrl)
  await key('v', ctrl)
  await wait("document.querySelector('.file-status')?.innerText.includes('into itself')")
  const sibling = path.join(root, '문서.md')
  const top = rows + '.find(x=>x.title===' + JSON.stringify(sibling) + ')'
  await js(top + ".dispatchEvent(new MouseEvent('click',{detail:1,bubbles:true}))")
  const { opendir } = fs.promises
  let release
  const gate = new Promise((resolve) => {
    release = resolve
  })
  try {
    fs.promises.opendir = async (file, ...options) => {
      if (file === dir) await gate
      return opendir(file, ...options)
    }
    await key('v', ctrl)
    await count('.file-status button', 1)
    await wait("document.querySelector('.file-status').innerText.includes('0/1')")
    for (let n = 0; n < 100 && !fs.existsSync(dir + ' copy'); n++)
      await new Promise((resolve) => setTimeout(resolve, 20))
    await scene('files-progress')
    assert.ok(fs.existsSync(dir + ' copy'))
    await js("document.querySelector('.file-status button').focus()")
    await js("document.querySelector('.file-status button').click()")
    await js("window.flowmux.service({op:'version'})")
    release()
    await wait("document.querySelector('.file-status')?.innerText.includes('cancelled')")
    await wait('document.activeElement===' + top)
    assert.equal(fs.existsSync(dir + ' copy'), false)
    assert.equal(read(path.join(dir, '문서.md')), 'First file')
    console.log('Partial cut retry and progress cancellation passed')
  } finally {
    release()
    fs.promises.opendir = opendir
  }
  await pick('notes.md')
  await pick('notes copy.md', ctrl)
  await key('c', ctrl)
  await count(selected, 2)
  await scene('files-selected')
  const { trashItem } = shell
  const trashed = []
  try {
    shell.trashItem = async (file) => {
      assert.equal(path.dirname(file), dir)
      trashed.push(file)
      await fs.promises.rename(file, path.join(path.dirname(root), path.basename(file)))
    }
    await key('Delete')
    await count('.file-row[data-depth="1"]', 1)
    assert.deepEqual(
      trashed.sort(),
      ['notes copy.md', 'notes.md'].map((x) => path.join(dir, x)),
    )
  } finally {
    shell.trashItem = trashItem
  }
  // Delete only the disposable sibling created by the initial copy.
  await js(top + ".dispatchEvent(new MouseEvent('click',{detail:1,bubbles:true}))")
  await key('Delete', shift)
  await count('dialog.alert', 1)
  await wait("document.querySelector('dialog button.danger').innerText==='Yes'")
  assert.equal(read(sibling), 'First file')
  await js("document.querySelector('dialog button.danger').click()")
  await count('.file-row', 2)
  assert.equal(fs.existsSync(sibling), false)
  if (process.env.FLOWMUX_CAPTURE)
    fs.writeFileSync(
      path.join(process.env.FLOWMUX_DESKTOP_PROFILE, 'file-scenes.json'),
      JSON.stringify(bounds),
    )
  assert.equal(read(path.join(dir, '문서.md')), 'First file')
  console.log(
    'Range, toggle, copy, cut, folder paste, trash interception and confirmed delete passed',
  )
}
