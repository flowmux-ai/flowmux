// SPDX-License-Identifier: GPL-3.0-or-later
// Only canonical GitHub issue and pull references can trigger an API lookup.
function reference(url) {
  if (typeof url !== 'string') return
  const match =
    /^https?:\/\/github\.com\/([a-z\d_.-]+)\/([a-z\d_.-]+)\/(pull|issues)\/([1-9]\d*)(?:[/?#]|$)/i.exec(
      url,
    )
  if (!match) return
  const [, owner, repo, kind, id] = match
  if ([owner, repo].some((part) => part === '.' || part === '..') || !Number.isSafeInteger(+id))
    return
  const pull = kind.toLowerCase() === 'pull'
  const short = owner + '/' + repo + '#' + id
  return {
    short,
    pull,
    number: +id,
    repo: owner + '/' + repo,
    endpoint: 'repos/' + owner + '/' + repo + '/' + (pull ? 'pulls' : 'issues') + '/' + id,
  }
}
function webUrl(value) {
  if (typeof value !== 'string' || !/^https?:\/\//i.test(value) || value.length > 8192) return
  try {
    const url = new URL(value)
    if (!url.username && !url.password) return url.href
  } catch {}
}
function createsPull(command) {
  return typeof command === 'string' && /\bgh(?:\.exe)?\s+pr\s+create\b/i.test(command)
}
// Keep only canonical references from successful tool results. Command output
// can contain credentials or unrelated URLs and never belongs in chat history.
function createdPulls(output) {
  const urls = new Set()
  if (typeof output === 'string') {
    for (const [link] of output.matchAll(/https?:\/\/github\.com\/[^\s"'<>()[\]]+/gi)) {
      const ref = reference(link)
      if (ref?.pull) urls.add('https://github.com/' + ref.repo + '/pull/' + ref.number)
      if (urls.size >= 20) break
    }
  }
  return [...urls]
}
module.exports = { reference, webUrl, createsPull, createdPulls }
