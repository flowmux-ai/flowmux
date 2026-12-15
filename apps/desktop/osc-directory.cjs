// SPDX-License-Identifier: GPL-3.0-or-later
exports.oscDirectory = (message) => {
  try {
    const url = new URL(message)
    if (url.protocol !== 'file:' || url.search || url.hash) return
    return { cwd: decodeURIComponent(url.pathname), host: url.hostname }
  } catch {}
}
