// SPDX-License-Identifier: GPL-3.0-or-later
// GTK features added to the desktop: welcome tour, unread highlights,
// Markdown files from the system and SVG, Lottie and JSON Lottie previews.
const fs = require('node:fs'),
  path = require('node:path'),
  zlib = require('node:zlib')
module.exports = async ({ js, wait, count, post, state }) => {
  const profile = process.env.FLOWMUX_DESKTOP_PROFILE
  const service = (q) => js('window.flowmux.service(' + JSON.stringify(q) + ')')
  const button = (label) =>
    wait(`(() => {
      const b = [...document.querySelectorAll('dialog button')].find((b) => b.innerText.trim() === ${JSON.stringify(label)})
      if (!b || b.disabled) return false
      b.click()
      return true
    })()`)
  await count('.terminal .xterm', 1)

  post({ welcome: true })
  await wait("document.querySelector('.welcome h3')?.innerText === 'Agent completion'")
  await wait("document.querySelector('.welcome img')?.naturalWidth > 0")
  for (let page = 2; page <= 6; page++) {
    await button('Next')
    await wait(`document.querySelector('.welcome [aria-live]')?.innerText === '${page} / 6'`)
  }
  await wait("document.querySelector('.welcome h3').innerText === 'Workspace overview'")
  await button('Get started')
  await count('.welcome', 0)
  console.log('Welcome tour showed six pages with screenshots and closed')

  const id = Object.keys(state().pids)[0]
  await service({ op: 'options', options: { agent_notification_target: 'workspace' } })
  post({ id, bytes: Buffer.from('\x1b]9;Parity notice\x07'), fixture: 'rows' })
  await wait("!!document.querySelector('.ws-target.attention')")
  await service({ op: 'options', options: { agent_notification_target: 'agent_bar' } })
  await count('.ws-target.attention', 0)
  console.log('Unread notices highlight the workspace only when chosen')

  const md = path.join(profile, 'notes.md')
  fs.writeFileSync(md, '# Reader check\n\nOpened from the system.\n')
  const tabs = await js("document.querySelectorAll('.tab').length")
  require('electron').app.emit('second-instance', {}, [process.execPath, md], profile)
  await count('.tab', tabs + 1)
  await wait("!!document.querySelector('iframe.editor.markdown')")
  console.log('A Markdown file from a second launch opened in Markdown Preview')

  const pane = await js(
    "document.querySelector('.tab.is-active').closest('[data-pane]').dataset.pane",
  )
  const open = (file) =>
    js(
      `window.flowmux.send(${JSON.stringify({ op: 'surface', kind: 'editor', pane, value: file })})`,
    )
  const svg = path.join(profile, 'icon.svg')
  fs.writeFileSync(
    svg,
    '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="red"/></svg>',
  )
  await open(svg)
  await wait("document.querySelector('.tab.is-active')?.innerText.includes('icon.svg')")
  await wait("document.querySelector('.image-view img')?.naturalWidth === 40")
  const animation = JSON.stringify({
    v: '5.7.0',
    fr: 30,
    ip: 0,
    op: 30,
    w: 80,
    h: 80,
    layers: [
      {
        ty: 4,
        ip: 0,
        op: 30,
        st: 0,
        ks: {
          o: { a: 0, k: 100 },
          r: { a: 0, k: 0 },
          p: { a: 0, k: [40, 40, 0] },
          a: { a: 0, k: [0, 0, 0] },
          s: { a: 0, k: [100, 100, 100] },
        },
        shapes: [
          { ty: 'rc', p: { a: 0, k: [0, 0] }, s: { a: 0, k: [40, 40] }, r: { a: 0, k: 0 } },
          { ty: 'fl', c: { a: 0, k: [1, 0, 0, 1] }, o: { a: 0, k: 100 } },
        ],
      },
    ],
  })
  const broken = zip('animations/a.json', animation)
  broken.writeUInt32LE(animation.length + 1, broken.readUInt32LE(broken.length - 6) + 24)
  fs.writeFileSync(path.join(profile, 'broken.lottie'), broken)
  await open(path.join(profile, 'broken.lottie'))
  await wait("document.body.innerText.includes('Damaged .lottie archive')")
  await count('.image-view .lottie svg', 0)
  fs.writeFileSync(path.join(profile, 'spin.lottie'), zip('animations/a.json', animation))
  await open(path.join(profile, 'spin.lottie'))
  await wait("document.querySelector('.tab.is-active')?.innerText.includes('spin.lottie')")
  await wait("!!document.querySelector('.image-view .lottie svg')")
  fs.writeFileSync(path.join(profile, 'spin.json'), animation)
  await open(path.join(profile, 'spin.json'))
  await wait("document.querySelector('.tab.is-active')?.innerText.includes('spin.json')")
  await wait("!!document.querySelector('.image-view .lottie svg')")
  fs.writeFileSync(path.join(profile, 'plain.json'), '{"name":"plain"}')
  await open(path.join(profile, 'plain.json'))
  await wait("document.querySelector('.tab.is-active')?.innerText.includes('plain.json')")
  await wait("!document.querySelector('.image-view') && !!document.querySelector('iframe.editor')")
  console.log('SVG, .lottie and Lottie JSON previewed; other JSON opened in the editor')
}
// One deflated entry, as .lottie archives store their animation.
function zip(name, text) {
  const raw = Buffer.from(text),
    data = zlib.deflateRawSync(raw),
    file = Buffer.from(name)
  const local = Buffer.alloc(30)
  local.writeUInt32LE(0x04034b50, 0)
  local.writeUInt16LE(8, 8)
  local.writeUInt32LE(data.length, 18)
  local.writeUInt32LE(raw.length, 22)
  local.writeUInt16LE(file.length, 26)
  const head = Buffer.alloc(46)
  head.writeUInt32LE(0x02014b50, 0)
  head.writeUInt16LE(8, 10)
  head.writeUInt32LE(data.length, 20)
  head.writeUInt32LE(raw.length, 24)
  head.writeUInt16LE(file.length, 28)
  const end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054b50, 0)
  end.writeUInt16LE(1, 10)
  end.writeUInt32LE(head.length + file.length, 12)
  end.writeUInt32LE(30 + file.length + data.length, 16)
  return Buffer.concat([local, file, data, head, file, end])
}
