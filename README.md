<div align="center">

# flowmux
![icon](resources/icons/flowmux-180.png)

**Agent Workflow Multiplexer Terminal** — *Go with the agents' flow.*

[![Build](https://img.shields.io/github/actions/workflow/status/flowmux-ai/flowmux/desktop.yml?branch=main&label=build)](https://github.com/flowmux-ai/flowmux/actions/workflows/desktop.yml)
[![Test](https://img.shields.io/github/actions/workflow/status/flowmux-ai/flowmux/test.yml?branch=main&label=test)](https://github.com/flowmux-ai/flowmux/actions/workflows/test.yml)
[![Latest release](https://img.shields.io/github/v/release/flowmux-ai/flowmux)](https://github.com/flowmux-ai/flowmux/releases/latest)

[Website](https://flowmux.org/) · [Releases](https://github.com/flowmux-ai/flowmux/releases/latest) · [Documentation](#documentation) · [Youtube](https://www.youtube.com/@flowmux)

<img src="resources/welcome/split.png" alt="Flowmux Desktop with two terminal panes" width="100%" />

[Watch the Desktop walkthrough](https://flowmux.org/#top)

</div>

Run AI coding agents side by side, with terminals, browser tabs, and task
notifications in one window. Flowmux 0.17 uses the same Electron desktop on **Linux, macOS and Windows**.

## Install

| Your computer | One command | Or download |
|---|---|---|
| **Windows x64** | `irm https://flowmux.org/install.ps1 \| iex` in PowerShell | [Flowmux-Setup-x64.exe](https://github.com/flowmux-ai/flowmux/releases/latest/download/Flowmux-Setup-x64.exe) |
| **macOS on Apple Silicon** | `curl -fsSL https://flowmux.org/install.sh \| sh` | DMG from [the latest release](https://github.com/flowmux-ai/flowmux/releases/latest) |
| **Ubuntu 22.04+**, amd64 or arm64 | `curl -fsSL https://flowmux.org/install.sh \| sh` | `.deb` from [the latest release](https://github.com/flowmux-ai/flowmux/releases/latest) |

The commands install the latest release and verify its SHA-256 checksum first.
The Electron desktop starts at **0.17.0**.

### Windows

You do not need administrator rights, Git or a source build. Pick one:

- **PowerShell** — open PowerShell and run:

  ```powershell
  irm https://flowmux.org/install.ps1 | iex
  ```

  It installs Flowmux for your account, then offers Git, GitHub CLI and the `claude`,
  `codex` and `agy` commands. You can skip each one.
- **Setup EXE** — download and run [Flowmux-Setup-x64.exe](https://github.com/flowmux-ai/flowmux/releases/latest/download/Flowmux-Setup-x64.exe).
- **Portable ZIP** — download `flowmux-desktop_VERSION_amd64.zip` from
  [the latest release](https://github.com/flowmux-ai/flowmux/releases/latest),
  extract all of it to a new folder and run `Flowmux.exe`.

Then open **Flowmux** from the Start menu. New tabs use PowerShell. Choose Command
Prompt under **Options → General → Default shell**. If a release has no publisher
signature, Windows SmartScreen can ask before it runs: compare the checksum, then choose
**More info → Run anyway**.

Before you install over a running copy, quit Flowmux and choose **Stop agents**.
See [Windows options, updates and removal](docs/setup.md#windows).

### macOS and Ubuntu

```sh
curl -fsSL https://flowmux.org/install.sh | sh
```

To install by hand, open the DMG and drag **Flowmux.app** into Applications, or run
`sudo apt install ./FILENAME.deb` with the downloaded filename.

### Upgrade and build

Upgrading from GTK? [Check the steps for your installation](docs/setup.md#upgrade-from-gtk).
On first launch, choose **Import** to copy supported workspaces into the desktop profile.
Keep the old profile until you have verified the migration. [Read about backups, history limits and rollback](docs/setup.md#backup-and-recovery).

[Build from source](docs/setup.md#build-from-source) ·
[macOS guide](packaging/macos/README.md)

## Features

These captures show the current desktop with sample projects and simulated agent output.

### Agent notifications

Know which agent needs you. When Claude Code, Codex, OpenCode, Gemini CLI,
or Antigravity CLI finishes a task or stops for approval, its workspace
lights up, the bell keeps the list, and a desktop notification pops up.
Click a notification to jump straight back to that agent.

<img src="resources/screenshot/desktop/notifications.gif" alt="agent notifications" width="100%" />

### Browser tab

Browse next to your terminals, or let your agents do it. With the
`flowmux browser` CLI an agent can open a page, read it, fill in fields,
and click through it in a pane you can watch. Browser tabs share Chromium
session data within each flowmux profile, separately from your host browsers.

Flowmux also supports opt-in [WebDriver automation](docs/webkit-automation.md)
for Selenium clients, with native input in separate temporary browser windows.

<img src="resources/screenshot/desktop/browser.png" alt="An agent checks a coupon on a local page in the browser tab beside its terminal" width="100%" />

### Chat

Talk to Claude Code, Codex, OpenCode, Gemini, Cline or Antigravity in a chat tab
beside your terminals. A chat shows replies, commands and file changes as they
happen, and asks before a step that needs your approval. Mention files with **@**,
paste images, queue the next message and return to any saved session. Click
**Add chat** in a pane or press **Ctrl+Shift+J**.

Scripts and other agents can use the same chats through `flowmux chat`.

<img src="resources/screenshot/desktop/chat.png" alt="A Codex chat shows a code change and asks to run a command" width="100%" />

### Split panes and overview mode

Split right or down, zoom into one pane when you need focus, and start
another agent in a new tab. Overview mode (**Ctrl+Alt+K**) shows every
workspace at once so you can jump between tasks.

Drag a tab outside the window to open it in a separate window, then drag it
back onto a tab bar or pane to move it between those windows. Terminal sessions,
browser pages, and unsaved editor buffers stay live. Separated windows support
split panes and new workspaces. Right-click a separated tab and choose
**Move to main window** to return it even when the main window is empty.
Live moves apply to windows separated from the same Flowmux instance.
Drop onto a workspace in the side panel to move directly into it. Drops between
independently launched instances are rejected without copying or closing the tab.

<img src="resources/screenshot/desktop/overview.gif" alt="split panes and overview mode" width="100%" />

### Files, worktrees, and AI usage

Browse the repository and open files in the built-in editor. The worktree
panel lists every Git worktree with its branch and path. **Ctrl+Alt+U** shows
Claude and Codex usage, which also stays in the bar below the terminal.

<img src="resources/welcome/files.png" alt="file and worktree views" width="100%" />

### Code Review

Review staged, unstaged, and new files in your terminal pane. Add comments
to code or whole files, then send the feedback with code context to a running
agent. Toggle Code Review with **Ctrl+Alt+E**.

<img src="resources/screenshot/desktop/review.png" alt="Code Review: comment on changes and send feedback to an agent" width="100%" />

### Search terminal output

Search output across workspaces and terminal tabs with **Ctrl+Alt+Shift+F**.
Each result shows its workspace and tab. Click a result or use the arrow keys
and Enter to jump to the matching line, even in a hidden tab.

<img src="resources/welcome/search.png" alt="Search terminal output across workspaces and jump to matching lines" width="100%" />

### Themes and keybindings

Pick a built-in theme, from Dracula to GitHub Light, or set your own colors
and fonts. Every shortcut can be rebound in **Options**, and the change works
right away without a restart.

<img src="resources/screenshot/desktop/theme.png" alt="theme settings" width="100%" />

### Image and Markdown viewers

Hover over a readable file path in a local terminal to underline it, even when it
wraps onto another line. Ctrl+click opens source and text files (including HTML,
Markdown and JSON) in the editor and images in the built-in viewer.
Ctrl+Shift+click opens the file with your system's default app. On macOS, Command
also works in place of Ctrl. Relative paths use the terminal's current directory.
Use quotes around paths with spaces.

You can also double-click an image in the file browser. SVG stays sharp at any
size and Lottie animations play right away. In the terminal,
Ctrl+click a web URL to open a browser tab on the right,
splitting vertically if needed. Further links add tabs to the same right browser pane.
The browser address bar opens web addresses; local pages need a local web server.

The Markdown preview refreshes every time you save, so you can
write in the built-in editor and watch the result side by side. Fenced `mermaid`
blocks render as diagrams offline, including in `flowmux-md-viewer --render-png`
output. Markdown previews accept files up to 1 MiB; larger files can be opened
as text in the editor. Invalid diagrams keep their source and show an error.

<img src="resources/screenshot/desktop/image.png" alt="image viewer" width="100%" />
<img src="resources/screenshot/desktop/markdown.png" alt="markdown live preview" width="100%" />

### Agent CLI

Control browser tabs, panes, and terminals through `flowmux` commands.
See the [CLI guide](AGENTS.md) for automation and JSON output.

### Team workspace

Give one lead agent a task. In a **Team workspace**, it works directly by default
and can use Claude Code, Codex, Gemini or agy workers in visible split panes when
parallel work or independent review is useful. A request can finish without any
workers. The lead preserves your constraints, verifies results and reuses related
conversations for corrections. Independent review starts a fresh conversation.

Install **Flowmux Team** for your agent from **Options → Skills**, then choose
**New Team Workspace** from the sidebar menu or command palette. Start your lead
agent there and ask it to delegate research, implementation, or review.
The skill's managed workers need macOS or Linux. On Windows, open workers with
`flowmux team-spawn`. See the [team guide](docs/agent-teams.md) for setup and example workflows.

<img src="resources/screenshot/desktop/team.png" alt="Team workspace: a lead agent delegates tasks to workers in visible split panes" width="100%" />

### AgentOffice

See your agents at work in a living pixel-art office. Each workspace with active
agents becomes a room, where characters work at desks, wait for your input, or
relax when their task is done. Status icons and speech bubbles help you spot who
needs attention across Claude Code, Codex, and other agents.

Open **AgentOffice** with the home icon in the side panel's **Agents** header.
Select an office sign to enlarge that room, or **All offices** to return to the
map. Click an agent to jump to its terminal, and press **Esc** to return to your
workspace. Team workers can create new split panes in the background while you
keep watching the office.

<img src="resources/screenshot/desktop/office.gif" alt="AgentOffice: watch agents across workspaces and select a character to open its terminal" width="100%" />

### Session Flow

Try more than one fix without losing the conversation. Right-click a Claude Code,
Codex, or OpenCode terminal → **Fork session**, and a branch with the same
history opens in a split on the right. Fork a fork to branch again. On Windows, open
this menu with **Ctrl+right-click**; a plain right-click copies the selection or pastes.

**Session Flow** draws the fork tree for the workspace, so you can see where each
branch came from and compare their results. Click a node to jump to its pane.
Closed branches stay in the graph; click one to resume it in a new split. Open
the panel with **View session flow** from the terminal menu or the button next
to the **Agents** bar.

<img src="resources/screenshot/desktop/sessions-lineage.png" alt="Session Flow: fork an agent session, see the fork tree, and jump to or resume any branch" width="100%" />

### SSH workspaces

Work on remote hosts with the same tabs and splits. Right-click the side
panel → **New SSH Workspace**, or run `flowmux ssh connect user@host`.

## Build from source

From a repository checkout on macOS or Ubuntu 22.04+:

```sh
./install.sh
```

On Windows x64, run this command from the repository root, including from a Flowmux terminal.

```bat
install.cmd
```

The Windows script offers to install missing build tools, then builds and installs an unsigned copy for your account.
It also offers to set up the `claude`, `codex` and `agy` commands if a new terminal cannot run them.
If Flowmux is running, finish your work, fully quit and reopen it from the Start menu to switch builds.
See the [setup guide](docs/setup.md#build-from-source) for prerequisites and platform options.

## Verify & repair

Run these in a Flowmux terminal.

```sh
flowmux doctor   # check setup
flowmux fix      # repair integrations
```

See [setup and troubleshooting](docs/setup.md) for installation and migration checks.

## Documentation

- [Documentation index](docs/README.md) · [Release history](https://github.com/flowmux-ai/flowmux/releases)
- [Keyboard shortcuts](docs/keybindings.md) · [Configuration](docs/configuration.md)
- [Agent CLI and browser automation](AGENTS.md) · [SSH workspaces](docs/ssh-workspaces.md)
- [Flowmux CLI skill: features and installation](docs/agent-skills.md) — install for your agent from **Options → Skills**.
- [Contributing](.github/CONTRIBUTING.md)

## License

[GPL-3.0-or-later](LICENSE) · [Notices](NOTICE).
[Third-party licenses and notices](docs/legal/THIRD_PARTY_LICENSES.md).
Inspired by [cmux](https://cmux.com/); an unofficial reimplementation,
not affiliated with cmux.
