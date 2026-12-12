<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Flowmux desktop preview

Opt-in shared UI based on main at `1e72e42d`. The GTK application remains the reference and continues to use its existing entry points. This is a development build. **Close all** stops all PTYs, including those in detached windows. **Keep running** leaves the desktop process and Rust host running, hides the windows and unmounts terminal views while parsers continue. Launching again with the same profile reopens the windows. If the frontend crashes, open the same profile to reattach to surviving terminals. Unsaved editor buffers, in-flight chats and browser processes have no such guarantee. A terminal or chat can also be kept in Background from its close dialog and reopened from Agents. Closing a detached window asks about its own workspaces. The preview remembers the sidebar width, agent panel height, sort mode and bar placement.

## Run locally

Use the repository Rust toolchain and Node.js 22.12 or newer. A Windows build needs the MSVC toolchain and a Windows SDK with ConPTY support. Run these commands from the repository root.

```sh
cargo build --locked --release -p flowmux-desktop-host
cd apps/desktop
npm ci
npm start
```

If npm disabled install scripts, run `node node_modules/electron/install.js` before starting. The app uses Windows PowerShell on Windows and a login shell from `$SHELL` on Unix. Set `FLOWMUX_DESKTOP_CWD` to an absolute start directory or `FLOWMUX_DESKTOP_SHELL` to an executable path to override the defaults. The host lookup order is `FLOWMUX_DESKTOP_HOST`, a staged binary in `apps/desktop/bin`, then release and debug Cargo targets. When cross-compiling, stage the executable for the OS where Electron runs. Keep a staged binary in sync with the checked-out sources.

On Windows, stage the CLI after compiling the release binaries. From the repository root in PowerShell, run the following commands. Replace the target directory if using a custom Cargo target. The desktop prepends this CLI directory to the PATH of its own shells only.

```powershell
New-Item -ItemType Directory -Force apps/desktop/bin/cli
Copy-Item target/release/flowmux-desktop-ctl.exe apps/desktop/bin/cli/flowmux.exe
Copy-Item target/release/flowmux-desktop-ctl.exe apps/desktop/bin/cli/flowmuxctl.exe
```

## Ownership

- The primary Electron window owns the sandboxed React application. Portals render the shared UI into same-origin native windows. The preload exposes a narrow interface to local content. The main process runs a single Rust host and owns clipboard, folder reveal, Git operations, profile writes, chat subprocesses and sandboxed browser views.
- The host reuses the core pane tree, surface identifiers, terminal titles and workspace colors. It owns shell processes, keeps their identities across layout changes and emits a new layout only for structural or metadata actions. The desktop and detached host authenticate each other over a private Unix socket or local Windows named pipe. Keep desktop-host.json private while the host is running. Losing the frontend leaves live PTYs running until explicit shutdown or shell exit. The in-memory replay window holds up to 1 MiB of raw output per terminal, 8 MiB across the profile. It can contain sensitive text and starts mid-stream after truncation. It is independent of the saved scrollback preference. The CLI requires the Electron process. The separate stdio test mode still exits on EOF.
- Stdin carries newline-delimited commands. Stdout carries little-endian length-prefixed frames. `J` holds JSON and `D` holds a 36-byte surface ID followed by raw PTY data. Each surface allows 32 unacknowledged chunks of up to 16 KiB. Input permits are returned after the PTY write.
- One xterm parser and a default of 5,000 lines of history per terminal survive UI moves. Only mounted views use a renderer add-on. Up to four may use WebGL in the main window. Other views use the DOM renderer, including detached windows where transferred WebGL canvases can appear blank.

## Shared UI

- Use the top-left workspace menu or the workspace context menu. Double-click a pane tab to edit its name. The Move picker uses the sidebar numbering and supports Back, Left and Escape.
- Drag a tab into the upper-left, upper-right or lower half of a pane to append it, split right or split below. The host moves the existing terminal and keeps its PID. Dropping onto the strip uses an insertion marker.
- Ctrl+Shift+N opens a new window. Ctrl+N adds a workspace to the focused window. Drag a terminal tab outside the window to detach it. Drop it back on a main pane or the empty main window, or choose **Move to main window** on the detached tab. Moving a tab preserves the running shell and its scrollback.
- Ctrl+Shift+F searches the active terminal. Ctrl+Alt+Shift+F searches retained lines in this window in small batches. Changing output invalidates stale results. The notification bell shows messages from BEL and OSC 9/777. Notifications are shared and can activate a terminal in another window.
- The sidebar and Agents bar use the core recognizer for terminal titles and sample local processes on Windows and Linux. Terminal detections are hints. The chat tab gets session identifiers and usage directly from Codex or Claude responses. Only explicit submissions run a chat CLI. The CLI uses the user's existing login, configuration and permissions. Review comments open as a draft and require a separate Send action.
- Launch SSH using an alias or user@host and the local OpenSSH client. Team workspaces expose their mode in the workspace tree. The control endpoint accepts a subset of Flowmux requests over a Unix domain socket or Windows named pipe, including tree, workspace listing and creation, new-tab, split, focus, notifications and basic browser navigation. The Windows CLI supports these commands inside the preview only. Use `flowmux --help` to list its commands. Unix continues to use flowmuxctl. The endpoint rejects shell overrides. Terminal keystroke injection and screen reads are unavailable.
- File browser and worktree actions change real files. The editor loads the checked-in Monaco bundle on demand. It supports UTF-8 files up to 4 MiB and rejects conflicting saves. Markdown Preview renders up to 1 MiB in a sandbox with raw HTML disabled. It loads the existing Mermaid bundle for diagram blocks. Git status displays PR numbers for locally fetched pull head refs matching HEAD. The review panel includes untracked files outside Git ignore rules, tracked changes and the last 30 commits. The working diff is limited to 4 MiB, 500 untracked paths and 512 KiB per untracked preview.
- The terminal uses the 16 ANSI colors of each bundled native theme. Launching from a noninteractive TERM=dumb environment clears inherited NO_COLOR in the new PTY. An explicit NO_COLOR in a normal terminal remains in effect. The stock PowerShell prompt colors the shell prefix and path. A custom prompt retains its output.
- Chat supports manual model and effort selection, Markdown, code copying, search, font zoom, queued messages, prompt recall, /clear, handoff drafts and @ file completion. The attachment button passes selected image files to Codex and other selections as local path references. The CLI still needs access to read those paths. Both providers stream text. Codex uses a per-turn app-server connection and displays the current command, file or permission request. Replies are scoped to one pending request. Plan mode only offers Deny. A session permission can expire when the app-server exits at the end of the turn. Plan uses the provider’s planning mode or a read-only configuration. Fork conversation asks the Codex app server for a child thread. Claude defers its native fork until the first submission in the new tab. Session Flow displays recorded parent and child relationships in the active directory and reopens closed chats. Claude approvals, interactive questions, terminal forks, rewind and historical imports remain incomplete.
- Options supports global zoom, default shell for new terminals, wheel sensitivity, focus color, light and dark modes, preset terminal palettes and overrides, chat text size and line height, font settings, scrollback, minimaps, notifications and shortcut capture. The build derives key assignments from the native config crate. Update checks GitHub only on request. Skills shows bundled instructions and checks, installs, updates and removes the bundled files for each supported agent. Changes are immediate. Modified content is saved beside the file with a .flowmux-backup- suffix. Linked destinations are rejected. Installing a skill does not install lifecycle hooks or provide missing CLI commands.

## Preview data

The first launch copies an existing Flowmux options.json into the separate flowmux-desktop-preview user data folder when found. Unsupported fields are kept. Use FLOWMUX_DESKTOP_PROFILE to isolate test runs. Layout and window bounds are saved locally. Relaunch starts fresh shells and restores tab types and saved paths. SSH, agent processes and terminal commands are never replayed. Unsaved editor changes must be saved before quitting.

Confirmed quit can store terminal text and restricted SGR color and style information locally, bounded to 256 KiB per terminal and 8 MiB overall. It can include secrets. Disable **Restore terminal scrollback** to remove that snapshot. The profile keeps up to 100 chat session records. Completed prompts and replies are stored locally in plain text in chat-history.json, up to 200 messages or 512 KiB per session, with a 4 MiB total budget. They may contain sensitive data. The preview cannot recover transcript content that earlier builds never saved. New conversation disconnects the tab from its previous history and preserves the old entry for resuming. The browser reuses the native Flowmux new-tab artwork. The Bookmarks popover moves to Browser tools below 560 px. Bookmarks explicitly saved by the user are stored in the desktop profile across app restarts. Bookmark URLs can contain query strings and fragments. URLs with embedded credentials cannot be bookmarked. With browser persistence enabled, new views use a persistent session and save HTTP(S) locations without credentials, query or fragment. Changing the partition takes effect for newly created views.
- The build bundles Inter, JetBrains Mono and Noto Sans KR with their licenses. Platform fallback still applies to missing glyphs. A failed WebGL initialization switches further mounts to the DOM renderer for this window.

## Checks

Run `cargo test --locked -p flowmux-desktop-host` from the root, then `npm test` and `npm run test:ui` in this directory. The latter requires a display and launches a hidden window with an isolated profile. Set `FLOWMUX_CAPTURE=1` to save snapshots there. Run `npm run test:reconnect` to terminate an isolated test frontend, continue a command offline, reopen the same terminal, then check explicit shutdown. Tests start real local shells. Use the default PowerShell on Windows or a POSIX shell on Linux.

The design test opens four workspaces and three tabs in the first workspace. It supplies five simulated agent states and compares 15 component rectangles with the 1280 × 820 design. The initial shell, this scene and the split-pane test are separate captures. The agent status labels follow the Korean design. The third tab is a Claude chat with no submitted prompt.

The UI test uses synthetic drag and keyboard events, checks real shell output in a detached window and searches for it after reattaching. It injects fixed OSC sequences for agent and notification cases. It never launches an agent. For a layout comparison set `FLOWMUX_CAPTURE=1` and `FLOWMUX_DESKTOP_CWD` to equivalent folders with the same basename on each platform, then run `npm run test:ui`. Compare the two resulting files with `node test/compare-layout.cjs first/bounds.json second/bounds.json`. The test checks positions and sizes rounded to CSS pixels. It does not compare rendered pixels with GTK.

On Windows, run `npm run build` followed by `.\test\memory.ps1`. Repeat with `$env:FLOWMUX_BENCH_LAYOUT='grid'` to keep four panes on screen. Set `$env:FLOWMUX_BENCH_LAYOUT='windows'` to detach and restore one of 12 tabs ten times and sample the first and tenth cycles. This uses real PowerShell processes and injects synthetic VT rows at the renderer IPC boundary. Each terminal must reach 5,000 history rows. The script samples the process tree three times per stage and records private working set and private bytes in a temporary folder. This hidden-window test measures memory only. It cannot establish displayed frame rate, typing latency, long-term stability or parity with GTK.

Set FLOWMUX_TEST_BACKGROUND=1 for an isolated two-process launch test. It sends a command while the terminal view is unmounted and checks the original process identity, shell variable and output after reopening.

Set FLOWMUX_TEST_FEATURES=1 for a second run of `npm run test:ui`. It exercises the new panels, local HTTP, Monaco, Markdown diagrams, chat fixtures, settings and reopening the same profile. The Windows-only PowerShell color scene is extra. Compare the common entries in features.json with the same layout checker. Set FLOWMUX_TEST_CLI to a native flowmuxctl executable on Unix to exercise the real protocol. Run `.\test\memory.ps1 -Mixed` for the editor, simulated chat and local page scenario.

For an opt-in local Codex smoke test, run `node test/provider-local.cjs`. This runs the installed Codex binary against an isolated loopback fixture and checks streamed text, independent fork and resumed threads. Approval prompts are covered by a separate local subprocess fixture. No user session is used.

## Parity still required

- Migration from existing GTK daemon sessions, full CLI support and SSH integration, project indexing and native input validation.
- AgentOffice reuses the 48 native designs and four-frame poses. It groups teammates into four-seat rooms, with no free walking, day/night cycle or shared events yet. Regenerate the checked-in art on Linux after a native debug build with `bash tools/office.sh`. Only the rooms on the map need decoded artwork. Session Flow, agent lifecycle hooks, team orchestration, native usage accounting and external agent testing still need work.
- Full browser automation, advanced editor and review actions, live remote PR status, additional options, team environment diagnostics, automatic updates and migration of existing sessions remain.
- Validate visible windows, IME, accessibility, performance, native clipboard, notification delivery and GTK visual parity on all platforms before switching defaults. macOS requires a separate native run.
