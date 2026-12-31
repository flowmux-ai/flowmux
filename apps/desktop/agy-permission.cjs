// SPDX-License-Identifier: GPL-3.0-or-later
// The numeric shortcut answers immediately. Enter could submit an unrelated draft.
const prompts = new Map([
  ['Run this command?', ['Command', 'Yes, run command', 'No, cancel']],
  ['Allow access to this file?', ['File access', 'Yes, allow access', 'No, deny access']],
  ['Allow creation of this file?', ['Create file', 'Yes, allow creation', 'No, deny creation']],
  ['Accept this file edit?', ['Pending edit', 'Yes, accept this change', 'No, reject this change']],
  ['Grant requested permission?', ['Tool', 'Yes, grant permission', 'No, deny permission']],
  ['Allow calling this tool?', ['MCP', 'Yes, allow tool call', 'No, deny tool call']],
])
const navigation = '  ↑/↓ Navigate'
const toolCount = /^● (?:Ran|Called|Explored|Edited) (\d+)\b/
const hints = [
  navigation,
  navigation + ' · tab Amend',
  navigation + ' · tab Amend · ctrl+g edit/expand command',
  navigation + ' · f full diff',
]

function agyComposer(term) {
  if (term._core?.coreService?.isCursorHidden !== false || term.modes.synchronizedOutputMode)
    return false
  const b = term.buffer.active
  const y = b.baseY + b.cursorY
  return (
    y > b.baseY &&
    b.getLine(y)?.getCell(0)?.getChars() === '>' &&
    b.getLine(y - 1)?.getCell(0)?.getChars() === '─'
  )
}

function agyPermission(term) {
  // agy hides the cursor while a menu owns input. Never search history or a draft.
  if (!term._core?.coreService?.isCursorHidden) return
  const modes = term.modes
  if (!modes.bracketedPasteMode || modes.synchronizedOutputMode) return
  const b = term.buffer.active
  const row = (i) => (i >= b.baseY && b.getLine(i)?.translateToString(true)) || ''
  const cursor = b.baseY + b.cursorY
  let footer = cursor
  let hint = row(cursor)
  // Consecutive identical requests can redraw only the tool count above the menu.
  const recount = toolCount.test(hint)
  if (recount) {
    footer = b.baseY + term.rows - 1
    while (footer > cursor && !row(footer)) footer--
    hint = row(footer)
  }
  if (!hint || /^esc to cancel(\s|$)/.test(hint)) hint = row(--footer)
  if (hint === '  f full diff') hint = row(--footer)
  // agy clips the shortcut legend at the right edge of a narrow split.
  if (!hint.startsWith(navigation) || !hints.some((s) => s.slice(0, term.cols).trimEnd() === hint)) return
  if (!b.getLine(footer).getCell(2)?.isBold()) return
  if (!recount) {
    for (let i = cursor + 1; i < b.baseY + term.rows; i++) if (row(i)) return
  }
  // A narrow split can wrap the last word of a choice onto its own line.
  const choice = (i, line) => {
    const next = row(i + 1).trimEnd()
    return !next || /^  [2-9]\. /.test(next) ? line : line.trimEnd() + ' ' + next
  }
  let deny
  for (let i = footer - 1; i > b.baseY; i--) {
    const line = row(i)
    if (/^  [2-9]\. No, /.test(line)) deny = choice(i, line.slice(5))
    if (!line.startsWith('> ')) continue
    const question = row(i - 1)
    const menu = prompts.get(question)
    if (!menu || !b.getLine(i - 1).getCell(0)?.isBold()) return
    const [title, yes, no] = menu
    if (choice(i, line) !== '> 1. ' + yes || deny !== no) return
    // Identify a request by the action under its heading, ignoring status repaints.
    const action = [question]
    for (let j = i - 2; j > b.baseY; j--) {
      const detail = row(j)
      if (/^─+$/.test(detail)) {
        if (row(j - 1) !== title) return
        const summary = toolCount.exec(row(j - 3)) || toolCount.exec(row(j - 4))
        if (summary) action.push(summary[1])
        return action.join('\n')
      }
      action.push(detail)
    }
    return
  }
}

module.exports = { agyComposer, agyPermission }
