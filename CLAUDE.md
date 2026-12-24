<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Developing flowmux

Rust workspace, edition 2021, declared MSRV 1.93. Use the exact toolchain in
`rust-toolchain.toml`. See [setup](docs/setup.md) for native dependencies and
[contributing](.github/CONTRIBUTING.md) for license checks.

## Build and verify

Run from the repository root:

```sh
cargo check --workspace --locked
cargo build --locked -p flowmux-desktop-host
npm ci --prefix apps/desktop
npm start --prefix apps/desktop
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
bash scripts/test-ci.sh linux
bash scripts/test-ci.sh macos
```

Use a separate desktop profile for live checks. On Windows follow the desktop
workflow for staging the CLI. The Electron UI connects to the Rust terminal
host. The Unix CLI and the independent Agent Host are packaged alongside the app.

For Electron UI or input changes, rebuild the affected components and run
the relevant [desktop scenarios](apps/desktop/QA.ko.md) in an isolated app.
Extend the corresponding scenario when adding an option or shortcut. Verify
the resulting behavior and record which parts used fixtures. Keep test
failures, skipped cases and hardware checks visible in the report.

The committed Monaco and Mermaid bundles support Rust builds without Node.js. Frontend
changes use `scripts/build-editor-assets.sh`; commit the rebuilt assets with
the source changes. Preserve upstream license markers in generated bundles.

## Implementation map

| Area | Source |
|---|---|
| Workspace, pane, tab, and SSH domain types | `crates/flowmux-core/` |
| Configuration, themes, keybindings, XDG paths, diagnostics | `crates/flowmux-config/` |
| Persistent window state, instance locks, agent sessions | `crates/flowmux-state/` |
| Shared state transitions and headless request handling | `crates/flowmux-daemon/` |
| Unix socket protocol and tmux compatibility parsing | `crates/flowmux-ipc/` |
| CLI commands, hooks, installers, PTY proxy | `crates/flowmux-cli/` |
| PTY spawning, input modes, terminal environment | `crates/flowmux-terminal/` |
| Browser operations, snapshots, selector references | `crates/flowmux-browser/` |
| Editor document I/O, recovery, search, asset server | `crates/flowmux-editor/` |
| OSC parsing and desktop notification transport | `crates/flowmux-notify/` |
| Process inspection and Git/worktree operations | `crates/flowmux-procmon/`, `crates/flowmux-vcs/` |
| Host cookie extraction and profile detection | `crates/flowmux-cookies/` |
| Electron windows, renderer, menus, terminal and browser | `apps/desktop/` |
| Terminal host, platform PTY handling and desktop IPC | `crates/flowmux-desktop-host/` |

Keep Chromium sandboxing enabled. Cookie imports require interactive consent.
Use the [desktop guide](apps/desktop/README.md) for isolated UI, package and
upgrade tests. Keep GTK data readers and migration fixtures compatible with
the previous release. Never restart a user's running desktop to test changes.

## Agent integration invariants

- Read [AGENTS.md](AGENTS.md) for the pane/browser command contract, including
  the preference for the in-app browser.
- The [Flowmux CLI skill](docs/agent-skills.md) covers product CLI and GUI
  workflows. Keep it user-facing; do not bundle development skills.
- New pane commands accept explicit IDs and use pane context where supported.
  Distinguish a pane's UUID from its individual tab surface UUID.
- Snapshot references belong to the latest snapshot of one browser surface.
  The snapshot must not add tracking attributes to the DOM. Reused token
  names from old snapshots must never act on another element. Copy complete
  opaque tokens, including their snapshot suffix.
- Hooks and user skill text are embedded in the CLI. Keep `doctor`/`fix`
  drift detection consistent with changes to installed payloads.
- Native lifecycle hooks are activity evidence; process inspection establishes
  identity/liveness; terminal text is fallback evidence. A title or screen
  scan must not rename a hook/process-owned agent. Turn completion is separate
  from session teardown or process death.
- Preserve unrelated agent handlers and notification configuration. Never
  modify the user's Codex hook trust decisions.
- Claude permission events lack a tool-use ID. Retain their batch marker until
  `PostToolBatch`; explicit input-tool waits are correlated by `tool_use_id`.
  Treat repeated starts/resolutions as idempotent. Retain resolved tool IDs
  until the turn/session boundary so delayed starts cannot reopen them.
  Session-level quota/API/input waits remain separate.
- Codex permission events lack a per-call resolution. Track their turn scope;
  ordinary `PostToolUse` must not clear an unrelated parallel permission wait.
  Match parent Stop against observed child identities; parent and child
  `turn_id` values differ. Keep this ledger runtime-only and clear it on
  session/process/surface end.
- Child-start events can be omitted when a child is reused, and another hook
  can block Stop. The observed ledger is not a complete process inventory;
  retain process/screen fallbacks.

Keep a failing case's workspace visibility and event ordering intact; check both
early completion and stuck working before committing lifecycle changes.

## Conventions

Use **side panel**, **workspace**, **pane**, **tab**, **browser tab**, and
**editor tab** consistently in user-facing text. A workspace owns the pane
tree; a pane contains tab surfaces. Use **workspace name** and **tab name**
for their displayed labels. Keep existing code identifiers unless a rename
is explicitly part of the task.

flowmux is GPL-3.0-or-later. Preserve SPDX headers, license texts, attribution,
and vendored notices. New source files need an SPDX header. Imported code or
assets must have compatible licenses and attribution.
