<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Configuration reference

The desktop stores `options.json` and `layout.json` in its profile. Defaults are
`~/.config/flowmux-desktop` on Linux, `~/Library/Application Support/flowmux-desktop`
on macOS and `%APPDATA%\flowmux-desktop` on Windows. Set `FLOWMUX_DESKTOP_PROFILE`
to use a separate profile. Change settings in **Options** while the app is running.
The `auto_resume_agent_sessions` setting controls recovery after **Keep running**.
Choosing **Stop agents** always starts fresh shells on the next launch.

### GTK migration sources and native CLI directories

The legacy configuration and state use the following paths.

| Directory | Linux default | macOS default | Environment override |
|---|---|---|---|
| Configuration | `~/.config/flowmux` | `~/Library/Application Support/flowmux` | `$XDG_CONFIG_HOME/flowmux` |
| Data | `~/.local/share/flowmux` | `~/Library/Application Support/flowmux` | `$XDG_DATA_HOME/flowmux` |
| State | `~/.local/state/flowmux` | `~/Library/Application Support/flowmux` | `$XDG_STATE_HOME/flowmux` |

Nonempty overrides take precedence. On macOS, state falls back to the data
directory when `XDG_STATE_HOME` is unset, including an `XDG_DATA_HOME` override.

## options.json

`zoom_percent`, `default_browser_engine`, `focus_border_color`,
`focus_border_opacity`, `focus_border_auto`, `persist_browser_session`, `auto_resume_agent_sessions`,
`process_isolation`, `child_oom_score_adj`, `pane_memory_high`, `pane_memory_max`,
`restore_terminal_scrollback`, `scrollback_lines`, `default_shell`,
`terminal_minimap_enabled`, `terminal_minimap_width`, `terminal_minimap_opacity`,
`system_notifications_enabled`, `agent_bar_mode`, `agent_sort_mode`,
`usage_bar_enabled`, `usage_bar_pins`, `cursor_blink`,
`cursor_blink_interval_ms`, `font_family`, `font_size`,
`editor_minimap_enabled`, `agent_notification_target`, `theme`, `theme_overrides`,
`keybindings`, `chat_auto_allow`, `chat_auto_allow_agents`, `agy_cli_auto_allow`, `chat_text_percent`,
and `chat_line_height_percent`.
`focus_border_auto` follows theme brightness: light themes use an opaque blue
focus indicator; dark themes use the default pale yellow at 30% opacity.
Turn off **Automatic focus colors** to use the saved color and opacity.
Older settings without this field enable automatic colors only when both
focus settings match the old defaults; custom settings remain manual.
`default_shell` selects the command for new tabs; a per-tab IPC `shell` takes
precedence, then `$SHELL` is used. On Windows the default is PowerShell.
Invalid commands fall back safely.
`agent_bar_mode` switches Agent Activity from the resizable lower side-panel
area to the compact bottom bar.
`agent_sort_mode` orders the side panel's Agents list: `attention` (default),
`workspace`, `recently_finished`, or `oldest_finished`. The sort button at the
right of the Agents header cycles through them. `attention` lists agents waiting
for input first, then failures, results and activity. `recently_finished` lists working agents
first, earliest request first, then finished agents with the latest finish
first; `oldest_finished` is the exact reverse. The time on each row is the sort
key: when the current turn was requested or the last one ended. flowmux times
these status changes itself, so agents without hooks sort too; the times last
for the running flowmux process, and an agent with no observed finish counts
as the longest finished.

An unresolved usage-limit wait shows **Waiting to retry** when automatic
continuation is observed, or **Usage limit reached; input required** after its
automatic continuation is canceled. Recognized terminal controls can supplement
an existing hook wait; they do not resolve it or change its original hook
evidence. The tooltip identifies retry context inferred from the screen.
Unknown context remains unknown, and elapsed time alone never completes a wait.
Live JSON exposes this supplemental basis as optional
`pending_waits[].context_evidence`, separately from `status_evidence`.

`usage_bar_enabled` defaults to `true`. Use **Pin to usage bar** in **AI Usage**
to choose which Claude/Codex usage windows appear in the footer. The selections
are saved in `usage_bar_pins`: an omitted or `null` provider keeps the automatic
selection; an empty array hides that provider's meters.

Desktop uses Chromium for every page. **Options → General → Browser profile for new tabs**
(`default_browser_engine`) chooses a separate Flowmux cookie store: Default, Chrome,
Firefox or Custom. It does not launch Chrome or Firefox or import their cookies.
`scrollback_lines` defaults to 5,000 and is
clamped to `1,000..=1,000,000` for newly created terminal tabs.

**Options → General → Terminal mouse wheel speed (×)** adjusts terminal wheel
scrolling from 0.5× to 5× in 0.25× steps. `terminal_wheel_scroll_multiplier`
defaults to 1.0. Changes apply immediately to open terminals and are saved for
new tabs and future launches. In terminal apps such as Codex, combined wheel
ticks count individually, up to 32 reports per event. At non-default speeds,
partial ticks accumulate and may also affect precise trackpad input in these
apps. Normal scrollback keeps its precise scrolling behavior. Browser pages
and the minimap are unaffected.

**Options → General → Experimental → Allow All Agent Permission Request (Chat
mode)** is a dangerous option that is off by default. Flowmux takes no
responsibility for its results. `chat_auto_allow` turns it on, and
`chat_auto_allow_agents` lists the agent names it applies to, such as
`"Claude"` or `"Codex"`. Options lists the agents that can start a chat, and a
saved agent that is unavailable. In a chat tab with a listed agent, each
permission request is answered with its allow-once choice, as a click on it
would, never with a choice that keeps allowing. Once the agent's session takes
the answer, the card reads, for example, **Allow once · Allowed automatically
by an experimental option**. A request that was already waiting is answered
when the option is turned on for its agent or its chat tab reconnects.
Questions and plan approvals still wait for the user, and so does a request
whose answer did not reach the agent. A Codex request for more sandbox access,
which lasts for the rest of its turn, also waits for the user. **Reset to defaults** turns the option off.
Every Flowmux window follows this option as another window saves it, so turning
it off in one window stops chat tabs in all of them from allowing requests.

**Options → General → Experimental → Auto-allow tool requests in Antigravity CLI (agy)**
(`agy_cli_auto_allow`) is off by default and independent of chat permissions.
Turning it on covers all local Flowmux terminals running `agy`, including
background tabs and requests already waiting. **Reset to defaults** turns it off.
Only enable it where your organization permits automated approval. Commands
and MCP tools can run and files can be read, changed or deleted without your review.

Flowmux sends the single key `1` when a recognized menu has the one-time
approval selected. It never adds Enter. To protect the draft that `agy`
restores, Flowmux ignores a second `1` or Enter in that tab for up to 300 ms
after automatic approval. Typing other text ends this pause early.
It works with a two-choice menu even when persistent approval is unavailable.
It leaves CLI flags, saved permissions and policy
unchanged. A blocked action with no approval choice stays blocked.

Recognition follows the English menus in `agy` 1.5.31 for commands, file
access, creation, edits, tool permissions and MCP calls. In a narrow split
the shortcut hint can be clipped and choices can wrap. The heading, question,
one-time choice and matching denial must still be visible in full. Unknown
prompts, standalone URL access, administrator elevation, sandbox exceptions,
questions and workspace trust require manual input.

Flowmux checks the live terminal on output, at most once every 300 ms. It
recognizes a repeated action when the tool count changes or the input prompt
returns between requests. If `agy` leaves the same menu on screen with no
visible change, answer it manually. Flowmux does not retry on a timer.

`process_isolation` defaults to `auto`: each terminal tab uses its own systemd
scope on Linux when the user service manager is available. `off` disables it;
macOS does not use systemd. Restart Flowmux after changing this option.
`child_oom_score_adj` defaults to 500 (clamped to `0..=1000`, `0` disables it)
and applies on Linux only when a tab runs without its own scope.
`pane_memory_high` and `pane_memory_max` accept binary sizes such as `64M`,
`4G`, or `64MiB`, and set `MemoryHigh`/`MemoryMax` for new tab scopes on Linux.
Limits are disabled by default; invalid or overflowing sizes are ignored.
A hard limit also disables swap in that scope. These options have no effect
when scope isolation is unavailable.

`terminal_minimap_enabled` defaults to `true`. It reserves a right gutter and
draws terminal cells as pixels without covering terminal text. Scrolling over
the minimap moves its local history window without moving the terminal;
clicking or dragging moves the terminal viewport. It includes the current
screen after commands such as `clear`; setting it to `false` restores the
standard scrollbar. Alternate-screen TUIs temporarily replace the minimap
with the standard scrollbar, restoring the minimap on exit. The TUI still owns
its history; the scrollbar cannot navigate history that the terminal does not retain.
`terminal_minimap_width` defaults to `40` pixels and is
clamped to `12..=96`. `terminal_minimap_opacity` defaults to `50` percent and
is clamped to `0..=100`. All three settings apply to open and new tabs.

`chat_text_percent` sets the text size of every chat tab, from `80` to `200`
with `100` as the default; **Options → General → Chat → Text size** offers the same steps
a chat's own zoom takes, and that zoom steps from the chosen size.
`chat_line_height_percent` sets the line height of chat text as a percentage of
its size, clamped to `100..=200`; leave it unset, or choose **Default**, for the
font's own line height. Both apply to open chat tabs at once. The rules the chat
tab's styles follow are in [chat design rules](chat-design.md).

`zoom_percent` applies to terminal and browser surfaces. Terminal zoom is
rounded to whole points. The options picker
keeps the exact saved percentage, even between its whole-point suggestions;
changing the base font size does not change that percentage. Editors keep
their own zoom per tab and use the last changed editor zoom as the default for
new tabs. The resolved theme plus `font_family` and `font_size` overrides are
applied live to both terminal and editor text; editor selection and cursor
colors follow the same theme.

## Notifications

The side-panel bell opens a larger notification list with agent icons, source
workspace/tab labels, and explicit Information, Completed, Input needed and Error
labels. **All / Unread** tabs combine with separate notification-type and workspace
selectors; their counts follow both selectors. For example, Unread + Errors shows
only unread errors. Filter selections last for the current window. Input requests
are an event category, not a claim that a request is still unresolved.

Opening the list does not mark notifications read. Opening a source tab marks
that source read; other tabs in its workspace remain unread. **Mark all read**
acknowledges every workspace without deleting history. The actions menu separates
**Delete read notifications** from **Delete all notifications**. Read entries keep
normal text contrast and lose their unread dot and bold title.

Clicking an entry follows its tab if it moved to another pane or workspace in the
same window, leaves Code Review, and reveals the terminal's latest output and
input prompt. It does not jump to an earlier conversation position. A closed or
missing source shows an explanation and leaves the notification unread.

The in-memory history retains at most 50 entries, removing read entries first.
It is not restored after restart. Identical anonymous same-tab messages within eight
seconds are suppressed. Correlated hook requests and responses use runtime identities:
repeated reports do not create new notifications, even after history is cleared;
new requests or responses remain separate even when their text matches. Accepted
new work starts a new response identity. Anonymous information and completion reports
remain separate because they do not establish a shared cause.
`system_notifications_enabled` controls OS delivery independently of this list.

## Theme file

The `theme` file in the configuration directory uses Ghostty's `key = value` format. It
supports `font-family`, `font-size`, `background`, `foreground`,
`cursor-color`, `selection-background`, `selection-foreground`, and
`palette = N=#rrggbb` for `N` from 0 to 15. A selected `options.json` theme
preset takes precedence over file colors; font values can still come from
the file. `theme_overrides` apply on top.

Terminal and editor colors use this theme, and the window chrome, including the
browser toolbar, uses its light or dark appearance. Web pages in browser tabs
follow the system's light/dark preference instead; the start page keeps the
Flowmux icon's dark background. Changing the terminal theme does not change the
color preference sent to websites.

flowmux does not automatically read `~/.config/ghostty/config`. Import a
compatible file with `flowmux theme import PATH`, then use **Reload config**
in the command palette. In **Options > Theme**, select **User theme file**
to use imported colors, or **Default** to use the built-in colors. A missing
user file uses the built-in defaults and is labeled in the list. Selecting a
preset does not remove the file; select **User theme file** to return to it.
Custom colors remain in effect when switching sources. The Theme tab shows
how many are active; each **Reset** button restores that field's inherited
color, while **Reset theme colors** restores all of them.
The live preview shows the background, text and the 16 normal and bright ANSI
colors, including overrides. GitHub Dark offers
a neutral dark palette; Gruvbox Light uses a warm cream canvas with stronger
accents. The Flowmux Contrast Dark/Light pair prioritizes colored-log legibility.
A `theme = ...` line does not load another theme
file; choose a built-in preset through Options instead. Other unsupported
keys are parsed but do not affect the UI.

## cmux.json

The command palette reads `cmux.json` from the focused local terminal's
current directory. It does not search parent directories. `commands` adds
command-palette entries, and `env` applies to those commands. The parser
accepts `name`, but the UI does not use it. Each command has `id`, `label`,
`run`, optional `cwd`, `target` (`focused_pane`, `split_down`, `split_right`,
or `new_surface`), and `confirm`.
`run` is an argv array, for example `["cargo", "test"]`; use
`["sh", "-lc", "..."]` when shell syntax is needed. JSON line and block
comments are accepted.

On Windows, Flowmux uses the shell that opened the target terminal. PowerShell
5.1 and 7 run the program with the call operator. Command Prompt uses a child
shell for command-specific environment variables. Use PowerShell for arguments
containing double quotes, percent signs or exclamation marks. Project commands
must fit on one terminal line.

## Keybinding overrides

`keybindings` maps action names to arrays of GTK accelerator strings. Omitted
actions keep their defaults; an empty array unbinds an editable action.
Copy and paste are fixed and ignore overrides. For example:

```json
{"keybindings": {"split-right": ["<Ctrl><Alt>p"], "next-workspace": []}}
```

See [keyboard shortcuts](keybindings.md) for action names and context behavior.

## State and environment

`layout.json` in the desktop profile is managed by Flowmux and is not a
user-editable configuration file. `state.json` in the state directory belongs to
the GTK app and is read only by the importer. Runtime context variables include
`FLOWMUX_PANE_ID`, `FLOWMUX_SURFACE_ID`, `FLOWMUX_WORKSPACE_ID`,
`FLOWMUX_TAB_ID`, `FLOWMUX_SOCKET_PATH`, and optional
`FLOWMUX_BUNDLED_CLI_PATH`. `FLOWMUX_RUNTIME_DIR` can isolate a smoke run;
`FLOWMUX_LOG` sets the tracing filter for console and daily file logging,
for example `debug`. See [setup and recovery](setup.md#backup-and-recovery) for the active profile paths.

For an agent-state investigation, set `FLOWMUX_AGENT_TRACE=1` before launching
an isolated Flowmux instance and its agents. This adds hook transport and state
decision diagnostics to the existing daily log files without changing console
verbosity or hook stdout. It is off by default. The records include surface,
sequence, hashed session keys, connection/delivery outcomes, and elapsed time;
they omit prompt text, messages, tool arguments, and raw session IDs. The keys
correlate records within the same build and are not authentication tokens.

`flowmux hooks doctor` reports installation separately from socket reachability
and current agent evidence. Its snapshot shows up to 32 agent surfaces, their
identity owner, status evidence/time, and up to eight wait summaries per agent.
It does not interpret silence as a failed or completed task. A successful hook
exit does not prove delivery; `acknowledged` means an IPC response was received,
while `applied` requires the server's explicit lifecycle receipt. `not_applied`
can mean a rejected or nontransitioning event. A timeout or disconnect leaves
application uncertain and never triggers a diagnostic retry. Consult the
matching state-decision record for the reason. A snapshot alone cannot explain
an earlier missed event; enable tracing before reproducing it. Existing user
logging overrides still apply independently.

`flowmux agents --explain` reads the running instance's current agent evidence.
Use `flowmux --json agents --explain --surface UUID` to inspect one exact tab
surface; without `--surface`, it includes every current agent presence. The
query does not focus a terminal, mark a result read, or resolve a request.
It includes identity ownership, status evidence, turn outcome, pending wait
summaries, and observed child work where a matching session ledger exists.
The ordinary `flowmux agents` listing keeps its existing format.

Child observations are partial. `children: null` means the ledger is unavailable,
not that no children exist. An empty `active` list means no active children are
currently observed. Child waits without a matching observed identity and turn
remain in `unattributed_waits`; the query does not guess their owner.
`parent_completion_pending` explains when an observed parent stop is held behind
child work. The returned surface identifies the parent terminal and is not a
child approval address. This command neither approves requests nor supplies an
approval API. Raw parent session IDs, messages, and transcript text are omitted;
child IDs, turn IDs, and wait scopes are included for correlation. An older
running instance may not support the explanation query.
