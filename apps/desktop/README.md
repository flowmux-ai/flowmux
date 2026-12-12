<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Flowmux desktop preview

Opt-in shared UI based on main at `1e72e42d`. The GTK application remains the reference and continues to use its existing entry points. This is a development build. Closing the preview ends its PTYs. Only the sidebar width persists.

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

- One Electron window owns a sandboxed renderer. The preload exposes a narrow interface to local content. The main process runs a single Rust host and owns clipboard, folder reveal and the read-only Git diff.
- The host reuses the core pane tree, surface identifiers, terminal titles and workspace colors. It owns shell processes, keeps their identities across layout changes and emits a new layout only for structural or metadata actions. A closed transport ends the host.
- Stdin carries newline-delimited commands. Stdout carries little-endian length-prefixed frames. `J` holds JSON and `D` holds a 36-byte surface ID followed by raw PTY data. Each surface allows 32 unacknowledged chunks of up to 16 KiB. Input permits are returned after the PTY write.
- One xterm parser and 5,000 lines of history per terminal survive UI moves. Only mounted views use a renderer add-on. Up to four may use WebGL. The others use the DOM renderer.

## Checks

Run `cargo test --locked -p flowmux-desktop-host` from the root, then `npm test` and `npm run test:ui` in this directory. The latter requires a display and launches a hidden window with an isolated profile. Set `FLOWMUX_CAPTURE=1` to save snapshots there. Tests start real local shells. Use the default PowerShell on Windows or a POSIX shell on Linux.

On Windows, run `npm run build` followed by `.\test\memory.ps1`. Repeat with `$env:FLOWMUX_BENCH_LAYOUT='grid'` to keep four panes on screen. This uses real PowerShell processes and injects synthetic VT rows at the renderer IPC boundary. Each terminal must reach 5,000 history rows. The script samples the process tree three times per stage and records private working set and private bytes in a temporary folder. This hidden-window test measures memory only. It cannot establish displayed frame rate, typing latency, long-term stability or parity with GTK.

## Parity still required

- Restore and daemon integration, live working directory tracking, configuration, themes and original key bindings.
- Agent activity, sessions, chat, teams, SSH, embedded browsing, files, editor and worktree tools. Inactive controls remain disabled.
- Full review flows including history and comments. The preview currently reads up to 4 MiB of tracked changes against HEAD.
- Validate native IME, clipboard, accessibility, modal focus, tab moves and screen captures against GTK. Test Windows, Linux and macOS with visible windows before switching defaults.
