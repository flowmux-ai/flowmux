// SPDX-License-Identifier: GPL-3.0-or-later
// Translate only these inline forms to Markdown tokens. Code spans and escaped tags stay literal.
export function markdownTags(state, silent) {
  if (state.src[state.pos] !== '<') return false
  const source = state.src.slice(state.pos, state.posMax)
  const br = /^<br\s*\/?>/i.exec(source)
  if (br) {
    if (!silent) state.push('hardbreak', 'br', 0)
    state.pos += br[0].length
    return true
  }
  if (state.linkLevel) return false
  const link = /^<a\s+href\s*=\s*(["'])([^"'<>]+)\1\s*>([^<]+)<\/a\s*>/i.exec(source)
  if (!link) return false
  if (!silent) {
    const { unescapeAll } = state.md.utils
    state.push('link_open', 'a', 1).attrSet('href', unescapeAll(link[2]))
    state.push('text', '', 0).content = unescapeAll(link[3])
    state.push('link_close', 'a', -1)
  }
  state.pos += link[0].length
  return true
}
