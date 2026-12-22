// SPDX-License-Identifier: GPL-3.0-or-later
// Links to local files in chat messages. Agents also write file:// URLs, paths
// with spaces and bare Markdown paths, which Markdown alone leaves as text.
const document = String.raw`\.(?:md|markdown|mdown)(?:#L\d+|:\d+)?`
// Ordinary text up to a bare path. The path must start a word, so globs and
// relative paths such as and/or/a.md stay text.
const bare = new RegExp(
  String.raw`([^\n$%&*+\-:<=>@[\\\]^_\x60{}~]*?)(?<=^|[\s([{"'“‘「『（【]|([*_]))` +
    String.raw`((?:file:\/\/|~)?\/(?!\/)[^\s<>"'()[\]\\|\x60]{0,1024}?${document})(?![\w-]|\.\w)(?=\2)`,
  'iy',
)
const spaced = new RegExp(
  String.raw`^\[([^\[\]\n]+)\]\(((?:file:\/\/|[a-z]:[\\/])?[^()<>"\n:]*${document}(?:#[^()\s]*)?)\)`,
  'i',
)

// The path that a link's destination names. Throws on a malformed escape.
function filePath(href) {
  return decodeURIComponent(href)
    .replace(/^file:\/\/(?:localhost)?(?=\/)/i, '')
    .replace(/^\/(?=[a-z]:[\\/])/i, '')
}

function install(md) {
  const { validateLink } = md
  md.validateLink = (url) => /^file:\/\/(?:localhost)?\//i.test(url) || validateLink(url)
  md.inline.ruler.before('link', 'spaced_file', (state, silent) => {
    if (state.src[state.pos] !== '[' || state.linkLevel) return false
    const match = spaced.exec(state.src.slice(state.pos, Math.min(state.posMax, state.pos + 4096)))
    if (!match || !/\s/.test(match[2].trim())) return false
    const { pos, posMax } = state
    if (!silent) {
      state.push('link_open', 'a', 1).attrSet('href', md.normalizeLink(match[2].trim()))
      state.pos = pos + 1
      state.posMax = state.pos + match[1].length
      state.linkLevel++
      md.inline.tokenize(state)
      state.linkLevel--
      state.push('link_close', 'a', -1)
    }
    state.pos = pos + match[0].length
    state.posMax = posMax
    return true
  })
  // ponytail: bare Windows paths stay text, because Markdown consumes their backslashes.
  md.inline.ruler.before('text', 'bare_file', (state, silent) => {
    if (state.linkLevel) return false
    bare.lastIndex = state.pos
    const match = bare.exec(state.src)
    if (!match || state.pos + match[0].length > state.posMax) return false
    if (!silent) {
      state.pending += match[1]
      state.push('link_open', 'a', 1).attrSet('href', md.normalizeLink(match[3]))
      state.push('text', '', 0).content = match[3]
      state.push('link_close', 'a', -1)
    }
    state.pos += match[0].length
    return true
  })
}
module.exports = { install, filePath }
