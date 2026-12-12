<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Flowmux desktop preview

Opt-in shared UI based on main at `1e72e42d`. The GTK application remains the reference and continues to use its existing entry points. This is a development build. Confirming close on the main window ends all PTYs, including those in detached windows. Closing a detached window asks to stop only its workspaces. The preview remembers the sidebar width, agent panel height, sort mode and bar placement.

## Run locally

Use the repository Rust toolchain and Node.js 22.12 or newer. A Windows build needs the MSVC toolchain and a Windows SDK with ConPTY support. Run these commands from the repository root.

```sh
cargo build --locked --release -p flowmux-desktop-host
cd apps/desktop
npm ci
npm start
```

If npm disabled install scripts, run `node node_modules/electron/install.js` before starting. The app uses Windows PowerShell on Windows and a login shell from `$SHELL` on Unix. Set `FLOWMUX_DESKTOP_CWD` to an absolute start directory or `FLOWMUX_DESKTOP_SHELL` to an executable path to override the defaults. The host lookup order is `FLOWMUX_DESKTOP_HOST`, a staged binary in `apps/desktop/bin`, then release and debug Cargo targets. When cross-compiling, stage the executable for the OS where Electron runs. Keep a staged binary in sync with the checked-out sources.

## Ownership

- The primary Electron window owns the sandboxed React application. Portals render the shared UI into same-origin native windows. The preload exposes a narrow interface to local content. The main process runs a single Rust host and owns clipboard, folder reveal and the read-only Git diff.
- The host reuses the core pane tree, surface identifiers, terminal titles and workspace colors. It owns shell processes, keeps their identities across layout changes and emits a new layout only for structural or metadata actions. A closed transport ends the host.
- Stdin carries newline-delimited commands. Stdout carries little-endian length-prefixed frames. `J` holds JSON and `D` holds a 36-byte surface ID followed by raw PTY data. Each surface allows 32 unacknowledged chunks of up to 16 KiB. Input permits are returned after the PTY write.
- One xterm parser and 5,000 lines of history per terminal survive UI moves. Only mounted views use a renderer add-on. Up to four may use WebGL in the main window. Other views use the DOM renderer, including detached windows where transferred WebGL canvases can appear blank.

## Shared UI

- Use the top-left workspace menu or the workspace context menu. Double-click a pane tab to edit its name. The Move picker uses the sidebar numbering and supports Back, Left and Escape.
- Drag a tab into the upper-left, upper-right or lower half of a pane to append it, split right or split below. The host moves the existing terminal and keeps its PID. Dropping onto the strip uses an insertion marker.
- Ctrl+Shift+N opens a new window. Ctrl+N adds a workspace to the focused window. Drag a terminal tab outside the window to detach it. Drop it back on a main pane or the empty main window, or choose **Move to main window** on the detached tab. Moving a tab preserves the running shell and its scrollback.
- Ctrl+Shift+F searches the active terminal. Ctrl+Alt+Shift+F searches retained lines in this window in small batches. Changing output invalidates stale results. The notification bell shows messages from BEL and OSC 9/777. Notifications are shared and can activate a terminal in another window.
- The sidebar and Agents bar use the core recognizer for OSC titles. These untrusted hints can change when a shell resets its title. They neither identify a native agent session nor control any process. AgentOffice, agent launch and managed background sessions still need the agent runtime.
- The build bundles Inter, JetBrains Mono and Noto Sans KR with their licenses. Platform fallback still applies to missing glyphs. A failed WebGL initialization switches further mounts to the DOM renderer for this window.

## Checks

Run `cargo test --locked -p flowmux-desktop-host` from the root, then `npm test` and `npm run test:ui` in this directory. The latter requires a display and launches a hidden window with an isolated profile. Set `FLOWMUX_CAPTURE=1` to save snapshots there. Tests start real local shells. Use the default PowerShell on Windows or a POSIX shell on Linux.

The design test opens four workspaces and three tabs in the first workspace. It supplies five simulated agent states and compares 15 component rectangles with the 1280 × 820 design. The initial shell, this scene and the split-pane test are separate captures. The agent status labels follow the Korean design. The third tab is a terminal until chat support lands.

The UI test uses synthetic drag and keyboard events, checks real shell output in a detached window and searches for it after reattaching. It injects fixed OSC sequences for agent and notification cases. It never launches an agent. For a layout comparison set `FLOWMUX_CAPTURE=1` and `FLOWMUX_DESKTOP_CWD` to equivalent folders with the same basename on each platform, then run `npm run test:ui`. Compare the two resulting files with `node test/compare-layout.cjs first/bounds.json second/bounds.json`. The test checks positions and sizes rounded to CSS pixels. It does not compare rendered pixels with GTK.

On Windows, run `npm run build` followed by `.\test\memory.ps1`. Repeat with `$env:FLOWMUX_BENCH_LAYOUT='grid'` to keep four panes on screen. Set `$env:FLOWMUX_BENCH_LAYOUT='windows'` to detach and restore one of 12 tabs ten times and sample the first and tenth cycles. This uses real PowerShell processes and injects synthetic VT rows at the renderer IPC boundary. Each terminal must reach 5,000 history rows. The script samples the process tree three times per stage and records private working set and private bytes in a temporary folder. This hidden-window test measures memory only. It cannot establish displayed frame rate, typing latency, long-term stability or parity with GTK.

## Parity still required

- Restore and daemon integration, live working directory tracking, configuration, themes and original key bindings.
- Full agent status, native session IDs, AgentOffice, sessions, chat, teams, SSH, embedded browsing, files, editor and worktree tools. Inactive controls remain disabled.
- Full review flows including history and comments. The preview currently reads up to 4 MiB of tracked changes against HEAD.
- Non-terminal menus, project command indexing and background close choices. Validate native IME, clipboard, accessibility, modal focus, tab moves and screen captures against GTK. Test Windows, Linux and macOS with visible windows before switching defaults.
