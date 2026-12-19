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
  const video = params.mediaType === 'video'
  if (page && (video || params.mediaType === 'audio')) {
    const flags = params.mediaFlags || {}
    groups.push(
      [
        flags.isPaused ? 'Play' : 'Pause',
        flags.isMuted ? 'Unmute' : 'Mute',
        'Loop',
        flags.isControlsVisible ? 'Hide Controls' : 'Show Controls',
        ...(video ? ['Enter Full Screen'] : []),
      ],
      [video ? 'Save Video As…' : 'Save Audio As…'],
    )
  }
  if (params.isEditable) groups.push(['Undo', 'Redo'], ['Cut', 'Copy', 'Paste', 'Select All'])
  else if (params.selectionText?.trim()) groups.push(['Copy'])
  if (page && !groups.length) groups.push(['Back', 'Forward', 'Reload'])
  // GTK enables WebKit's developer extras, which add Inspect Element.
  if (page) groups.push(['Inspect Element'])
  return groups.filter((g) => g.length)
}

// Only the integration harness reads this; it cannot click native menus.
let last = null

function show(wc, params, { page, openLink, window } = {}) {
  const nav = wc.navigationHistory
  // Electron has no media player actions; act on the clicked element from an
  // isolated world, which the page cannot intercept.
  const zoom = wc.getZoomFactor()
  const at = Number(params.x) / zoom + ',' + Number(params.y) / zoom
  const media = (code) => () => {
    const find = `document.elementsFromPoint(${at}).find((e) => e instanceof HTMLMediaElement)`
    wc.executeJavaScriptInIsolatedWorld(
      1103,
      [{ code: `((m) => m && (${code}))(${find})` }],
      true,
    ).catch(() => {})
  }
  const run = {
    Play: media('m.play()'),
    Pause: media('m.pause()'),
    Mute: media('m.muted=true'),
    Unmute: media('m.muted=false'),
    Loop: media('m.loop=!m.loop'),
    'Show Controls': media('m.controls=true'),
    'Hide Controls': media('m.controls=false'),
    'Enter Full Screen': media('m.requestFullscreen()'),
    'Save Video As…': () => wc.downloadURL(params.srcURL),
    'Save Audio As…': () => wc.downloadURL(params.srcURL),
    'Inspect Element': () => {
      if (!wc.isDevToolsOpened()) wc.openDevTools({ mode: 'detach' })
      wc.inspectElement(params.x, params.y)
    },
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
  const m = params.mediaFlags || {}
  // ponytail: media in subframes only offers Save; add frame offsets to reach it.
  const player = (!params.frame || params.frame === wc.mainFrame) && !m.inError
  const enabled = {
    Play: player,
    Pause: player,
    Mute: player && !!m.hasAudio,
    Unmute: player,
    Loop: player && !!m.canLoop,
    'Show Controls': player && !!m.canToggleControls,
    'Hide Controls': player && !!m.canToggleControls,
    'Enter Full Screen': player,
    'Save Video As…': !!m.canSave,
    'Save Audio As…': !!m.canSave,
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
    ...group.map((label) => ({
      label,
      enabled: enabled[label] ?? true,
      click: run[label],
      ...(label === 'Loop' && { type: 'checkbox', checked: !!m.isLooping }),
    })),
  ])
  last = { labels: groups, run: (label) => enabled[label] !== false && run[label]() }
  if (!process.argv.includes('--integration-test'))
    Menu.buildFromTemplate(template).popup({ window })
}

module.exports = { items, show, last: () => last }
