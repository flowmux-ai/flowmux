// SPDX-License-Identifier: GPL-3.0-or-later
// Native right-click menus for web pages and text fields, which Chromium
// leaves empty in Electron. WebKit shows similar defaults in GTK.
const { Menu, clipboard } = require('electron')

// Labels for Electron's context-menu params. `page` adds link and navigation items.
function items(params, page) {
  const groups = []
  // WebKitGTK also offers downloads for links and images.
  if (page && params.linkURL)
    groups.push(['Open Link in New Tab', 'Download Linked File', 'Copy Link Address'])
  if (page && params.mediaType === 'image' && params.srcURL)
    groups.push(['Save Image As…', 'Copy Image', 'Copy Image Address'])
  if (params.isEditable) groups.push(['Undo', 'Redo'], ['Cut', 'Copy', 'Paste', 'Select All'])
  else if (params.selectionText?.trim()) groups.push(['Copy'])
  if (page && !groups.length) groups.push(['Back', 'Forward', 'Reload'])
  return groups.filter((g) => g.length)
}

// Only the integration harness reads this; it cannot click native menus.
let last = null

function show(wc, params, { page, openLink, window } = {}) {
  const nav = wc.navigationHistory
  const run = {
    'Open Link in New Tab': () => openLink(params.linkURL),
    'Copy Link Address': () => clipboard.writeText(params.linkURL),
    // The tab's download tracking handles both, as for a page download.
    'Download Linked File': () => wc.downloadURL(params.linkURL),
    'Save Image As…': () => wc.downloadURL(params.srcURL),
    'Copy Image': () => wc.copyImageAt(params.x, params.y),
    'Copy Image Address': () => clipboard.writeText(params.srcURL),
    Undo: () => wc.undo(),
    Redo: () => wc.redo(),
    Cut: () => wc.cut(),
    Copy: () => wc.copy(),
    Paste: () => wc.paste(),
    'Select All': () => wc.selectAll(),
    Back: () => nav.goBack(),
    Forward: () => nav.goForward(),
    Reload: () => wc.reload(),
  }
  const flags = params.editFlags || {}
  const enabled = {
    Back: nav.canGoBack(),
    Forward: nav.canGoForward(),
    'Open Link in New Tab': !!openLink,
    ...(params.isEditable &&
      Object.fromEntries(
        ['Undo', 'Redo', 'Cut', 'Copy', 'Paste', 'Select All'].map((l) => [
          l,
          !!flags['can' + l.replace(' ', '')],
        ]),
      )),
  }
  const groups = items(params, page)
  if (!groups.length) return
  const template = groups.flatMap((group, i) => [
    ...(i ? [{ type: 'separator' }] : []),
    ...group.map((label) => ({ label, enabled: enabled[label] ?? true, click: run[label] })),
  ])
  last = { labels: groups, run: (label) => enabled[label] !== false && run[label]() }
  if (!process.argv.includes('--integration-test'))
    Menu.buildFromTemplate(template).popup({ window })
}

module.exports = { items, show, last: () => last }
