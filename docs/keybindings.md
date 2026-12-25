<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Keyboard shortcuts

Shortcuts are the built-in defaults from `flowmux-config`. Except for copy
and paste, they can be changed under Options → Keybindings. Action names are the keys used in
`options.json`. Linux and macOS use the platform-specific accelerators below.

| ActionId | Linux | macOS |
|---|---|---|
| split-right / split-down | Ctrl+Shift+PageUp / PageDown | Cmd+Shift+PageUp / PageDown |
| focus-left/right/up/down | Alt+Arrow | Alt+Arrow |
| close-surface / quit-app | Alt+W / Ctrl+Shift+W | Alt+W / Cmd+Shift+W |
| next/prev-surface | Ctrl+Shift+Right / Left | Cmd+Shift+Right / Left |
| next/prev-workspace | Ctrl+Tab / Ctrl+Shift+Tab | same |
| workspace-1 … workspace-8 | Alt+1 … Alt+8 | same |
| copy / paste | Ctrl+Shift+C / Ctrl+Shift+V | Cmd+C / Cmd+V |
| new-surface / new-browser-surface | Ctrl+Shift+T / B | Cmd+Shift+T / B |
| new-chat-surface | Ctrl+Shift+H | Cmd+Shift+H |
| new-workspace / new-window | Ctrl+N / Ctrl+Shift+N | Cmd+N / Cmd+Shift+N |
| rename-active-workspace | Ctrl+Alt+R | Ctrl+Alt+R |
| command-palette | Ctrl+Shift+P | Cmd+Shift+P |
| terminal-search | Ctrl+Shift+F | Ctrl+Shift+F |
| search-all-terminals | Ctrl+Alt+Shift+F | Ctrl+Alt+Shift+F |
| toggle-pane-zoom | Ctrl+Alt+M | Ctrl+Alt+M |
| toggle-workspace-overview | Ctrl+Alt+K | Ctrl+Alt+K |
| copy-pane-path | Ctrl+Shift+K | Cmd+Shift+K |
| toggle-worktree-panel / toggle-file-browser | Ctrl+Alt+W / Ctrl+Alt+F | Cmd+Alt+W / Cmd+Alt+F |
| toggle-usage-popover | Ctrl+Alt+U | Cmd+Alt+U |
| toggle-session-panel | Ctrl+Alt+J | Ctrl+Alt+J |
| toggle-session-flow | Ctrl+Alt+B | Ctrl+Alt+B |
| open-diff-review | Ctrl+Alt+E | Ctrl+Alt+E |
| open-tig | Ctrl+Alt+G | Cmd+Alt+G |
| toggle-agent-office | Ctrl+Alt+O | Ctrl+Alt+O |

**Ctrl+Alt+R** renames the active workspace even while a terminal has focus,
so terminal programs do not receive that chord. In terminal Emacs, press
Escape and then Ctrl+R for `C-M-r`, or unbind the action in Options → Keybindings.

Moving focus restores a zoomed pane first. From the rightmost pane, **focus-right**
enters an open Files or Worktrees panel, and **focus-left** returns to the pane.
**open-tig** opens a terminal tab and types `tig`, so the shell stays when tig quits.

The side-panel footer toggles **Code Review** from the icon immediately right of AI usage.
**Ctrl+Alt+E** and the pane's **Code Review** menu item also toggle between the
review and the previous tab, preserving unfinished comments.
Its right-hand icon group scrolls horizontally (including with the mouse wheel).
Resizing keeps the right edge visible and clips icons from the left; Options stays fixed.

Shift+Enter in a terminal commits pending IME composition before sending
the agent newline sequence (Escape followed by carriage return). This is
not an editable action. PgUp/PgDn follow xterm.js and the foreground
application.

Shift+Tab remains available to terminal applications, including Claude Code's
mode switch. On WSL/WSLg, flowmux commits pending IME composition and sends
the back-tab sequence (`ESC [ Z`) directly to avoid dropped IBus input.
This workaround applies only to the focused terminal; Ctrl+Shift+Tab still
switches workspaces, and other platforms keep their native terminal handling.

When the embedded editor has focus, it also provides its local editing
shortcuts: Ctrl/Cmd+S saves, Ctrl/Cmd+Shift+S opens Save As,
Ctrl/Cmd+Alt+S saves all, Ctrl/Cmd+F and Ctrl/Cmd+H find and replace,
Ctrl/Cmd+P opens a file, Ctrl/Cmd+Shift+F searches the workspace, and
Ctrl/Cmd+W closes the current document and its editor tab when it is the last
document in that tab. Standard editing chords —
Ctrl/Cmd+C/X/V copy/cut/paste, Ctrl/Cmd+A select all, Ctrl/Cmd+Z undo —
work natively inside the editor, and the terminal-style Ctrl+Shift+C/V
copy/paste also routes to the focused editor. flowmux surface shortcuts
such as Alt+W remain global. On Linux, Ctrl+Shift+Left/Right stays local to
the editor for word selection instead of switching tabs. The same applies to a
chat's text fields on every platform: the default tab chords select text there,
by word with Ctrl+Shift+Left/Right on Linux and Windows. Click outside the field,
or bind another chord, to switch tabs.

Alt+W asks before closing the active tab. Cancel or Escape keeps it open.
Closing the last tab also removes its pane; closing the last pane asks before
removing the workspace. Unsaved editor changes still require confirmation.

## Context behavior

| Input | Terminal, browser, or Files focused | Embedded editor focused |
|---|---|---|
| flowmux layout, tab, workspace, panel, window, zoom, palette, and tig shortcuts listed above | Runs the flowmux action | Runs the same flowmux action |
| copy / paste | Targets the focused terminal or file view | Targets the editor selection or cursor |
| terminal-search | Searches the focused terminal or browser | Searches the editor workspace |
| Alt+Arrow | Moves focus between panes | Moves focus between panes |
| Arrow, PageUp/PageDown, Home/End | Remains local to the focused surface | Moves the editor cursor or viewport; Shift extends the selection |
| Text input, Enter, Tab, Backspace, Delete, and IME composition | Remains local to the focused surface | Remains entirely inside the editor |

Text selection with Ctrl+Shift+Left/Right in the Linux editor and in chat text
fields takes precedence over tab switching. The other layout, workspace, and
panel shortcuts remain available while editing.

See the [configuration reference](configuration.md) for the JSON shape.

**Search all terminals** also appears in the command palette and as a
magnifying-glass button immediately right of Files in the side panel. It searches the
retained output of every open terminal tab across this window's workspaces,
including hidden tabs and SSH terminals. Results show the workspace and tab
name plus matching text. Select a result with a click, or use Down and Enter,
to activate that tab and scroll to the highlighted search text, even in long
wrapped lines. Escape closes the search and cancels pending result navigation.
Search is literal and ignores case unless **Match case** is enabled.
Refresh searches new output. The first 500 matching lines are displayed, with
**Show more results** to expand the list. Output removed from scrollback and closed
tabs are unavailable; changed results ask you to refresh.
