// SPDX-License-Identifier: GPL-3.0-or-later
// Links to local files in chat messages. Agents also write file:// URLs, paths
// with spaces and bare Markdown paths, which Markdown alone leaves as text.
const document = String.raw`\.(?:md|markdown|mdown)(?:#L\d+|:\d+)?`
// Ordinary text up to a bare path. The path must start a word, so globs and
// relative paths such as and/or/a.md stay text.
// A path with spaces has no clear end in text, so it cannot contain Markdown
// syntax or the start of another path, and becomes a link only if it exists.
const opening = String.raw`\s([{"'“‘「『（【`
const bare = new RegExp(
  String.raw`([^\n$%&*+\-:<=>@[\\\]^_\x60{}~]*?)(?<=^|[${opening}]|([*_]))((?:file:\/\/|~)?\/(?!\/)` +
    String.raw`(?:[^\s<>"'()[\]\\|\x60]{0,1024}?|(?<spaced>(?:(?![${opening}](?:~|file:\/\/)?\/)[^\n<>[\]\\|\x60*~$:]){0,1024}?))` +
    String.raw`${document})(?![\w-]|\.\w)(?=\2)`,
  'iy',
)
// Agents sometimes prefix destinations with a zero-width character (notably U+200C).
const marker = String.raw`(?:[\u200b-\u200d\u2060\ufeff]|%e2%80%8[b-d]|%e2%81%a0|%ef%bb%bf)`
const leadingMarkers = new RegExp('^' + marker + '+', 'i')
// An explicit link can name any file type if its destination looks like a path.
const filePrefix = String.raw`(?:file:\/\/(?:localhost)?\/(?:[a-z]:[\\/])?|[a-z]:[\\/])`
const spaced = new RegExp(
  String.raw`^\[([^\[\]\n]+)\]\(((?:${marker}*${filePrefix})?(?:[^()<>"\n:]|\([^()<>"\n:]*\))*` +
    String.raw`(?:${document}(?:#[^()\s]*)?|(?<=[\\/](?:[^()<>"\n:\\/]|\([^()<>"\n:\\/]*\))*)\.[\w-]+(?:#L\d+|:\d+)?))\)`,
  'i',
)

// The path that a link's destination names. Throws on a malformed escape.
function filePath(href) {
  return decodeURIComponent(href)
    .replace(/^file:\/\/(?:localhost)?(?=\/)/i, '')
    .replace(/^\/(?=[a-z]:[\\/])/i, '')
}

function install(md) {
  const { normalizeLink, validateLink } = md
  md.normalizeLink = (url) => normalizeLink(url.replace(leadingMarkers, ''))
  md.validateLink = (url) => /^file:\/\/(?:localhost)?\//i.test(url) || validateLink(url)
  md.inline.ruler.before('link', 'spaced_file', (state, silent) => {
    if (state.src[state.pos] !== '[' || state.linkLevel) return false
    const match = spaced.exec(state.src.slice(state.pos, Math.min(state.posMax, state.pos + 4096)))
    if (!match || !/\s/.test(match[2].trim())) return false
    const href = md.normalizeLink(match[2].trim())
    if (!md.validateLink(href)) return false
    const { pos, posMax } = state
    if (!silent) {
      state.push('link_open', 'a', 1).attrSet('href', href)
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
    if (!silent && match.groups.spaced != null) {
      state.pending += match[1]
      state.push('file_path', '', 0).content = match[3]
    } else if (!silent) {
      state.pending += match[1]
      state.push('link_open', 'a', 1).attrSet('href', md.normalizeLink(match[3]))
      state.push('text', '', 0).content = match[3]
      state.push('link_close', 'a', -1)
    }
    state.pos += match[0].length
    return true
  })
  md.renderer.rules.file_path = (tokens, i) => {
    const text = md.utils.escapeHtml(tokens[i].content)
    try { return possibleFile(md, filePath(md.normalizeLink(tokens[i].content)), text) }
    catch { return text }
  }
}
// The renderer turns this into a link after finding the file.
const possibleFile = (md, name, html) =>
  '<span data-path="' + md.utils.escapeHtml(name) + '">' + html + '</span>'
// Inline code such as `docs/my file.md`, which can also be a command.
const spacedCode = (text) =>
  text.length <= 1024 && /^(?!\\\\|\/\/|[a-z][\w+.-]+:)\S[^<>\n]*\s[^<>\n]*\.[\w-]+(?:#L\d+|:\d+(?::\d+)?)?$/i.test(text)

module.exports = { install, filePath, possibleFile, spacedCode }
