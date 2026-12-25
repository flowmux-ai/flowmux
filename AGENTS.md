<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Agents working inside flowmux

Use **Flowmux** for the product display name and **flowmux** for commands,
packages, and identifiers. Keep this spelling in UI text, documentation, and
new assets; do not capitalize the middle letter of the product name.

This file tells AI coding agents (Claude Code, Codex CLI, OpenCode,
similar) how to drive `flowmux` from inside one of its panes — the
in-app browser, plus terminal automation, layout inspection, and
context discovery over the same `flowmux` CLI. It is loaded
automatically by every agent that follows the AGENTS.md convention; you
do not need to instruct agents to read it.

For code changes in this repository, also read [CLAUDE.md](CLAUDE.md) for the
build, test, and implementation rules. The filename does not restrict that
development guide to Claude. [Flowmux CLI skill](docs/agent-skills.md) covers
feature categories, CLI workflows, and how to install, inspect, update, or
remove the skill.

If you (the agent) are running inside a `flowmux` PTY, **prefer the
flowmux browser over Playwright / Puppeteer / a system Chromium** for
any task whose goal is to read or interact with a web page. The flowmux
browser already runs in a pane next to your terminal, supports the
same kind of "snapshot → click/fill" loop, and keeps the user's
attention in one window. Spawning a separate Chromium hides the page
from the user and breaks parity with how flowmux is intended to be used.

## Runtime fix verification

When fixing a runtime or UI bug in flowmux, do not stop at unit tests,
`cargo check`, or installation. Reproduce the same live scenario in a
running flowmux instance and verify the user-visible state changed as
expected before reporting completion. If live verification is impossible,
state the exact blocker.

For desktop changes, use the [functional checks](apps/desktop/QA.ko.md).
Add a regression that exercises the user action and checks its effect in the
affected view or process. For settings, also check existing and new targets,
restart and reset where applicable. A saved value or a dispatched command
alone establishes only that step. Report the OS, build, input, observed result,
substituted dependencies and any untested cases.

Never close or restart a user's active flowmux or agent session to test a fix.
Use an isolated instance with separate state and runtime directories. On macOS,
use a short runtime path under `/tmp`.

## How to know you are inside flowmux

`flowmux` injects these env vars into every PTY it spawns:

```
FLOWMUX_PANE_ID         <uuid>
FLOWMUX_SURFACE_ID      <uuid>     (specific tab surface inside the pane)
FLOWMUX_WORKSPACE_ID    <uuid>
FLOWMUX_TAB_ID          <uuid>     (alias of FLOWMUX_WORKSPACE_ID)
FLOWMUX_SOCKET_PATH     /run/user/.../flowmux-<pid>.sock
FLOWMUX_BUNDLED_CLI_PATH /usr/local/bin/flowmux   (optional)
```

If `FLOWMUX_PANE_ID` is set, you are inside a local flowmux PTY. Use the
flowmux browser flow below. SSH remote shells do not inherit this context;
control their workspace from a local CLI with explicit workspace IDs.

## Standard workflow

Flowmux hooks tell the agent when its pane is in a Team workspace. Without that
notice, work inline and do not load the `flowmux-team` skill or run its helper unless
the user explicitly asks for a worker. Read the skill only when about to delegate,
again after an update or loss of its instructions. Its `scripts/team.py context`
confirms the exact session's workspace; never guess from cwd or
focus. In Team mode, default to the current agent. Delegate through the skill only
for useful independent parallel work, justified independent review, or explicit
user requests. Size and workspace type alone do not justify workers. Preserve user
constraints in each assignment; verify the result. Close an idle worker with
`team.py close JOB` using its latest receipt when no follow-up or inspection is planned.
Independent review requires
`--fresh-session`; related corrections use `followup`. Use `--no-fallback` when a
specific or different provider is required. Ordinary workspaces stay inline.
Do not substitute native subagents for Team panes. Assigned Team workers complete
their own task without further delegation. Report unresolved context/setup failures.

The shell examples use `jq` to extract the returned pane ID (`sudo apt
install jq` on Ubuntu). Web work follows the same shape every time:

```bash
# 1. Open a browser pane next to the terminal and capture its id. flowmux
#    auto-detects the calling pane via FLOWMUX_PANE_ID — no flags needed.
#    If a browser
#    pane already exists to the right, the URL opens as a new tab in
#    that pane (placement_strategy = "reuse_right_sibling"); otherwise
#    flowmux splits the source pane vertically.
#    Codex resolves its live session instead of inherited pane variables;
#    use browser open URL --pane UUID for an explicit source pane.
OPEN=$(flowmux --json browser open https://example.com)
PANE=$(printf '%s' "$OPEN" | jq -r '.browser_pane_opened.pane')
# → {"browser_pane_opened":{"pane":"<uuid>","placement_strategy":"split_right"|"reuse_right_sibling"}}

# 2. The themed start page has a blank address field and centered Flowmux icon,
#    but its internal URL remains about:blank. Wait for the requested URL first,
#    then for that document to finish loading.
flowmux browser wait pane:$PANE --url example.com
flowmux browser wait pane:$PANE --ready-state complete
# Each wait prints true on success and false on timeout. Do not continue
# when it prints false.

# 3. Observe the visible page with a bounded snapshot. Compact JSON retains
#    opaque ref tokens (e.g. `e1-<snapshot-id>`), states and page metadata. Refs belong to
#    the active browser tab. Take a fresh snapshot after switching tabs,
#    navigation, page changes, or another snapshot.
flowmux browser snapshot pane:$PANE --compact --viewport --max-nodes 40 --max-chars 12000

# 4. Assign BUTTON_REF / FIELD_REF / CHECK_REF from the current snapshot's
#    complete tokens (for example e3-<snapshot-id>), not short names such as e3.
flowmux browser click pane:$PANE "$BUTTON_REF"
flowmux browser fill  pane:$PANE "$FIELD_REF" "user@example.com"
flowmux browser type  pane:$PANE "search terms" # active element
flowmux browser press pane:$PANE Enter

# 5. Probe state. All of these stream stdout as `true` / `false` /
#    integer for easy bash parsing.
flowmux browser is-visible pane:$PANE "$BUTTON_REF"
flowmux browser is-enabled pane:$PANE "$BUTTON_REF"
flowmux browser is-checked pane:$PANE "$CHECK_REF"
flowmux browser count      pane:$PANE ".result-row"

# 6. Read content.
flowmux browser text  pane:$PANE "$BUTTON_REF"
flowmux browser value pane:$PANE "$FIELD_REF"
flowmux browser attr  pane:$PANE "$BUTTON_REF" href
flowmux browser url   pane:$PANE
flowmux browser title pane:$PANE
```

For a known target, prefer `find PANE --role button --name Save --exact` with
an output budget. Use `--interactive` only for controls, not article reading.
Inspect `truncated`; filtered/viewport output is not the whole page even when
untruncated. Expand scope only when necessary. Use typed `wait`/receipts for
completion and `form` for multiple fields instead of repeated full snapshots.
Every snapshot/find replaces refs; refresh the required scope after navigation,
node replacement or user handoff and keep complete ref tokens.

## Action coverage

Snapshot JSON includes `page.surface_id`. Use `flowmux browser --surface UUID ...`
to target that specific tab even if the active tab changes. The surface must
belong to the supplied pane; closed or foreign tabs fail without falling back.
This option applies to every browser command except `open`.

| Verb family | flowmux supports | Notes |
|---|---|---|
| navigate / back / forward / reload / url / title | yes | |
| snapshot / find (semantic filters + refs) | yes | DOM is **not** modified; bounded/partial output reports `truncated` |
| diagnose / control | yes | Runtime support checks and per-tab task handoff; see [browser tasks](docs/browser-workflow.md) |
| --receipt / --expect-text / --expect-url | yes | Observed action results; timeout never repeats the action |
| click / dblclick / hover / focus / blur | yes | by ref token |
| scroll | yes | `REF X Y`, or `--pages N [--within REF]` by viewport heights |
| pointer / drag | yes | CSS viewport coordinates; verify the resulting page state |
| fill / select / type / press | yes | type & press act on the active element |
| form | yes | bounded ref-based field list; per-field verification, no submit command |
| run | yes | up to 20 ordinary commands in one call; stops on error, unmet wait, dialog, popup or document change |
| task | yes | owning task name, step, wait reason and user action; results in the task bar |
| check / uncheck | yes | radios cannot be unchecked individually |
| is-visible / is-enabled / is-checked / count | yes | return strings or ints |
| text / value / attr | yes | read by ref |
| read / links / grep / query / options | yes | read-only page text chunks, links, text search, CSS queries and option lists; refs are kept |
| eval (low-level JS) | yes | escape hatch only |
| eval-async | yes | async function body; waits for the returned Promise with `--timeout-ms` |
| screenshot | yes | viewport PNG, or `--full-page` for a document PNG; see the CLI skill for platform limits |
| record | yes | sampled silent MP4 via ffmpeg/libx264; 1–60 seconds, 1–10 fps |
| media | yes | audio/video ref: status, play, pause, seek seconds, mute, unmute; returns playback state |
| download | yes | tab-scoped list, cancel ID, directory EXISTING_PATH; poll terminal state before using a file |
| dialog | yes | page alert/confirm/prompt: status, accept ID [--text TEXT], dismiss ID |
| file-chooser | yes | status, select ID PATH... --root DIR, cancel ID; responds to a pending page file input |
| wait | yes | polls for selector / text / url / ready-state / JS predicate (timeout + poll interval) |
| viewport / network mocking / CDP screencast | no | WebKitGTK 6 / WKWebView do not expose CDP; use `record` for sampled video |

## When the task really needs Playwright / Puppeteer

For tasks requiring trusted input through WebKit, see
[browser automation](docs/webkit-automation.md). macOS provides a native WebDriver
subset; Linux uses WebKitWebDriver. This opt-in mode creates
separate ephemeral Flowmux browser windows for WebDriver clients. Linux requires
an input-enabled WebKitGTK build. Neither platform attaches to existing pane tabs
or changes the input implementation of the browser CLI below.

The in-app browser runs on WebKitGTK 6 (Linux) or WKWebView (macOS),
neither of which exposes the Chrome
DevTools Protocol. If a task strictly requires CDP-only features
(network request mocking, full-page tracing, accurate device viewport
emulation, etc.), say so explicitly and run an external Playwright
session **alongside** the flowmux browser, not in place of it. Even then,
the user-facing flow (the page they are looking at) should still live
in the flowmux pane — copy URLs / outputs back into flowmux's WebView so
the user can see what the agent is doing.

## Beyond the browser: terminal, layout & context

The same `flowmux` CLI also drives terminals, panes, and tabs. Pane IDs accept
`pane:<uuid>` or a bare UUID. Commands with optional pane arguments use
`$FLOWMUX_PANE_ID`; commands such as `send-keys` still require an explicit ID.
Check `flowmux <command> --help` for each command. Add `--json` for structured output.

```bash
# Context discovery — where am I, and what is supported?
flowmux --json identify        # pane / surface / workspace / socket ids
flowmux --json capabilities    # supported browser verbs + unsupported (CDP-only) ones

# Layout inspection — what panes and tabs exist?
flowmux --json tree            # workspace -> pane -> tab tree, with the active tab marked

# Terminal automation (tmux-style) — drive another terminal pane
flowmux send-keys pane:$OTHER 'npm run dev'     # type literal text (escapes accepted)
flowmux send-key  Enter --pane pane:$OTHER      # send one named key (Enter/Tab/ArrowUp/…)
flowmux read-screen pane:$OTHER                 # dump that pane's buffer text*

# Workspace / pane / tab control
flowmux workspace current               # focused workspace id
flowmux workspace new --background --root /p  # create a workspace without switching the user's view
flowmux workspace focus <workspace>     # switch the user's view (never do this just to see your own panes)
flowmux new-tab --workspace <workspace> --cwd /tmp # open a terminal tab
flowmux focus-pane pane:$P              # grab keyboard focus (in a background workspace: remembered, not applied)
flowmux close-pane  pane:$P             # close a pane (refuses the last pane)
flowmux focus-tab  <surface> --pane $P  # activate a tab (no keyboard focus steal from a background workspace)
flowmux close-tab  <surface> --pane $P  # close a tab (refuses the last tab of the last pane)
```

The user may be working in another workspace while you run. Every pane
command above, `browser open` and the JS-based browser actions operate on
panes in a background workspace without changing what the user sees, so
keep working there. Only `workspace focus` and the user's own clicks switch
the visible workspace. Native `click`/`dblclick`/`hover`/`press` need the tab
on screen and fail immediately in a background workspace; use `fill`,
`select`, `eval` or `wait` instead, and report what still needs the visible
tab rather than switching workspaces. A tab opened while its workspace was
hidden has no viewport until shown once, so `check` and `--viewport`
snapshots do not work there yet.

Chat tabs (an agent's native conversation view) do not accept `send-keys` or
`read-screen`; drive them with `chat`:

```bash
flowmux --json chat list                         # chat tabs: surface, pane, agent, state, queued
flowmux --json chat new --pane pane:$P --agent codex --cwd /p  # open a chat with the agent's defaults
flowmux chat send --surface $CHAT 'text'         # shown in the chat; queued while a turn runs
flowmux chat wait --surface $CHAT --timeout 600  # 0 done, 2 waiting for the user, 124 timeout
flowmux --json chat read --surface $CHAT --turns 2  # prompt, answer text and outcome per turn
flowmux chat stop|end --surface $CHAT            # stop the turn / end the agent session
```

`chat send` never confirms elevated access for the user and never touches the
draft. Sent to an offline chat, it starts the chat's connection and fails; send
again once `chat status` reports `ready`. A chat agent's commands follow its tab,
also after the tab moves; `identify` reports the pane that shows it.

The `send-keys` + `read-screen` pair is the core terminal loop: launch
or feed a command in another pane, then read its output to decide what
to do next. `close-pane` and `close-tab` refuse to remove a workspace's final
pane/tab. A pane containing unsaved editor documents can still display a
confirmation dialog and wait for a user decision; do not treat a pending
close request as successful or bypass the unsaved-work prompt.

*`read-screen` reads the viewport directly from the VTE terminal buffer, so
it needs no optional terminal feature. A pane without a terminal surface
cannot supply terminal output.

## Claude Code session messaging

Claude Code 2.1.224+ can message other independent Claude sessions on the
same machine. flowmux gives unnamed Claude sessions a stable name and exposes
the live pane-to-session mapping:

```bash
flowmux --json agents
```

To contact Claude in another pane, find its `session_name` with that command,
confirm it exists with Claude's `ListAgents` tool, then send plain text with
`SendMessage`. `ListAgents` is the source of truth: a name can be stale after
the user runs `/rename`, and a session launched outside the flowmux shim may
have no mapped name. In that case, match the working directory shown by
`ListAgents` against the `root` in `flowmux --json agents`.

Use Claude messaging for coordination with an existing Claude session.
Use `send-keys` only for non-Claude programs or when messaging is unavailable;
use agent teams when one lead needs to create and manage new teammates.
Messages cannot approve permissions, change settings, or run slash commands.
Never use another session to bypass a permission denied in this one.

## Claude Code agent teams — no tmux required

flowmux ships a `tmux` compatibility shim (installed by `flowmux fix`
into the agent shim dir, which is already on every pane's `PATH`).
When a Claude Code lead runs with `teammateMode: "tmux"` inside a
flowmux pane, its swarm calls are translated natively: the swarm
session becomes a workspace, and every teammate runs in its own pane
of that workspace. Teammates keep coordinating through Claude Code's
own task list and messaging; flowmux only provides the panes.

```bash
# One-time setup:
flowmux fix

# In the lead's settings (or per session):
#   { "env": { "CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS": "1" },
#     "teammateMode": "tmux" }
claude   # then ask the lead to spawn teammates
```

Notes:

- Only swarm-scoped invocations (`tmux -L claude-swarm-*`, the
  `claude-swarm` session, or pane ids flowmux handed out) are
  intercepted; any other `tmux` usage inside a pane still reaches the
  real tmux binary. Set `FLOWMUX_TMUX_SHIM=0` to disable interception.
- Because teammate panes are flowmux PTYs, each teammate also gets
  `FLOWMUX_PANE_ID` etc. and can drive the in-app browser and the
  verbs above.

## DO NOT

- Do not invoke `playwright install`, `npx playwright open`,
  `puppeteer.launch()`, or system Chromium / Chrome / Firefox just to
  read a public URL. The flowmux browser already covers that flow.
- Do not stamp `data-flowmux-ref` or any other attribute on the live
  DOM. flowmux's snapshot intentionally keeps the page untouched —
  ref tokens are resolved server-side.
- Do not assume ref tokens survive across snapshots or page
  navigation. After a navigate / reload action
  call (use `--wait` to return after the new document loads), take a
  fresh snapshot before the next ref-based action.

## Reference

- Skill: `.agents/skills/flowmux-browser/SKILL.md` (categorized Flowmux CLI manual).
- Project rules: [`CLAUDE.md`](CLAUDE.md).
