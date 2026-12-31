// SPDX-License-Identifier: GPL-3.0-or-later
// GTK's image viewer test for a Lottie animation saved as .json.
function isLottie(text) {
  // Do not parse every JSON file that opens in the editor.
  if (!/"layers"\s*:/.test(text)) return false
  let value
  try {
    value = JSON.parse(text)
  } catch {
    return false
  }
  const positive = (key) => typeof value?.[key] === 'number' && value[key] > 0
  return (
    typeof value?.v === 'string' &&
    Array.isArray(value.layers) &&
    ['w', 'h', 'fr'].every(positive) &&
    typeof value.ip === 'number' &&
    typeof value.op === 'number' &&
    value.op > value.ip
  )
}
// The picture that an editor document describes, if Image Preview can draw it.
function vectorType(name, text) {
  if (/\.svg$/i.test(name)) return text.length <= 4 * 1024 * 1024 ? 'svg' : undefined
  if (/\.json$/i.test(name) && isLottie(text)) return 'lottie'
}
module.exports = { vectorType }
