// SPDX-License-Identifier: GPL-3.0-or-later
// Windows shells report file:///C:/dir. Return the drive path the host validates.
exports.oscDirectory = (message, platform) => {
  try {
    const url = new URL(message)
    if (url.protocol !== 'file:' || url.search || url.hash) return
    let cwd = decodeURIComponent(url.pathname)
    if (platform === 'win32' && /^\/[A-Za-z]:(?:\/|$)/.test(cwd))
      cwd = cwd.slice(1).replaceAll('/', '\\') + (cwd.length === 3 ? '\\' : '')
    return { cwd, host: url.hostname }
  } catch {}
}
// ConEmu OSC 9 subcommands that Windows Terminal also honors: 9;4 taskbar
// progress (winget, PowerShell 7.4 and later) and 9;12 prompt start. ConPTY
// passes them through. They are state updates, never notification text.
exports.oscStatus = (message) => /^(?:4;[0-4](?:;\d{0,3})?|12)$/.test(message)
