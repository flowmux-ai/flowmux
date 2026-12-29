// SPDX-License-Identifier: GPL-3.0-or-later
// The end of a reply that is still arriving can look like text and then turn
// into a code block, heading, list, table or link. Showing both makes the reply
// grow and shrink, so hold the ambiguous part back until more text settles it.
function settled(text) {
  return text
    // A table header until its delimiter row is complete.
    .replace(/(?<!\|[ \t]*\n)(?<=^|\n)[ \t]*\|[^\n]*(?:\n[ \t|:-]*)?$/, '')
    // A line of markers only, such as part of a closing code fence.
    .replace(/(?<=^|\n)[ \t>]*(?:[`~]{1,2}|[-=+*_#|:][-=+*_#|: \t]*|\d{1,3}[.)]?)[ \t]*$/, '')
}
function install(md) {
  // Each delta renders the whole reply. Avoid rebuilding thousands of syntax
  // spans until completion. Diff colors convey additions and deletions.
  const fence = md.renderer.rules.fence
  md.renderer.rules.fence = (tokens, i, options, env, renderer) => {
    const block = tokens[i]
    if (env.streaming && block.content.length > 4096 && !/^(diff|patch)(\s|$)/i.test(block.info.trim()))
      options = { ...options, highlight: null }
    return fence(tokens, i, options, env, renderer)
  }
  md.core.ruler.after('block', 'partial_end', ({ src, tokens, env }) => {
    if (!env.streaming) return
    const at = tokens.findLastIndex(token => token.nesting >= 0)
    const last = tokens[at]
    if (last?.type === 'fence' && !src.trimEnd().endsWith(last.markup)) {
      // Its first line can still be the language name.
      if (last.content.trim()) last.attrSet('data-open', '')
      else tokens.splice(at, 1)
    } else if (last?.type === 'inline') {
      // Show the label of an unfinished link, and close unfinished emphasis and code.
      let text = last.content.replace(/!?\[([^\][\n]*)(?:\](?:\([^)\n]*)?)?$/, '$1').replace(/[*_`~]+$/, '')
      for (const marker of ['`', '**']) if (text.split(marker).length % 2 === 0) text += marker
      last.content = text
    }
  })
}
module.exports = { settled, install }
