// SPDX-License-Identifier: GPL-3.0-or-later
// Integration tests never read or write a user's keyring.
let saved = null
module.exports = async (_, value) => {
  if (value) saved = value
  else if (saved) await require('node:timers/promises').setTimeout(450)
  return saved
}
