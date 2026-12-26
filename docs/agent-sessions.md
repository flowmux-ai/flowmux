<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Agent sessions

## Running agents and closing tabs

Terminals, and the agents typed or started in them with **New Agent**, run in the
desktop's terminal host. Chat agents run in the desktop itself.

Closing a tab, pane, workspace or window asks for confirmation. When a live agent
would stop, or a chat has been used since Flowmux started, the dialog also offers
**Keep running**, which moves a tab or workspace to Background. Agents there stay in the **Agents** list, marked
**Background**; select one to bring it back. A terminal without an agent ends
with its tab.

Quitting Flowmux with a live agent offers two choices. **Keep running** hides
every window and leaves the processes running; opening Flowmux again returns to
them. **Stop agents** ends the local terminals in all windows, and the next start
restores the layout and directories with new shells. See
[terminal lifecycle](setup.md#terminal-lifecycle) for what happens when the
terminal host itself is lost.

**New Agent** asks whether to work with the agent in a chat or run its CLI in a
terminal tab. The project directory starts from the focused tab's directory. A
provider whose CLI is not installed is listed but cannot be selected. **Open in
a new workspace** starts the agent as the only tab of a new workspace; it is the
only choice when no local terminal pane is focused.

A workspace row shows the status and attention state of the agents whose tabs
are in that workspace.

## Agents on the Agent Host

On macOS and Linux, `flowmux agent run` starts an agent in a separate Agent Host,
independent of the desktop. Closing its tab or quitting Flowmux detaches the view
and leaves the agent running. Host failure, OS shutdown and expired external
credentials can still interrupt work. On Windows the command runs the agent in
the desktop's own terminal host.

```sh
flowmux agent run --background --cwd /path/to/project -- claude
flowmux agent ls
flowmux agent open INSTANCE_ID --pane PANE_ID
flowmux agent interrupt INSTANCE_ID
flowmux agent terminate INSTANCE_ID
# Only after normal termination has timed out (5 seconds):
flowmux agent terminate INSTANCE_ID --force
# Stop every execution of the running Host:
flowmux agent stop-host
```

Omit `--background` to open the new execution in the current pane, or provide
`--pane PANE_ID`. `agent handoff` lists the Host's agents and shells, and
`agent handoff INSTANCE_ID` attaches one to the current terminal; add `--move`
to take over a view that is open elsewhere.

The **Agents** list shows these executions as **Running · Background** without a
view, **Running · Open** in another view and **Running · Visible** in this
desktop. Select a row to focus its tab or choose a local terminal pane or **New
workspace** for it, or drag the row onto a local pane. The desktop never starts
an Agent Host to fill the list. After a restart, open the execution again from
Agents.

The button on a row terminates the agent after a confirmation. If it has not
exited after five seconds, the same button forces termination. Nothing is killed
automatically. A CLI acceptance receipt does not mean the process has exited;
check `agent ls`. If a control response is lost, inspect the execution before
retrying.

Linux launches require a reachable systemd user manager, cgroup v2, and writable
`cgroup.kill` support. Each execution enters its own scope before the provider
starts, so `setsid` and double-forked children remain part of that execution. If
containment cannot be established, launch fails before provider code runs. Force
termination kills only that execution's scope.

Each Flowmux build uses an Agent Host socket named for its protocol version, so
agents of another version keep running when you switch builds. To stop such a
Host, select **Check other Agent Hosts** in Agents and choose it, or pass its
exact path to `flowmux agent stop-host --host-socket PATH`. Stopping a Host ends
its agents and shells. Add `--force` only after a normal stop has timed out.

Inside a managed execution, `flowmux identify` and the Flowmux Team context
check resolve the current view through the Host. Inherited pane IDs are not used.
A detached execution returns `no_attached_view`; it never selects another pane.

## Saved sessions

Click **Agent sessions** in the side-panel footer or press **Ctrl+Alt+J** to toggle
the right-side session panel. While open, it follows the focused terminal tab's
Claude Code, Codex, OpenCode, Antigravity (`agy`), Cline, or Gemini CLI identity.
Closing it
leaves the file and worktree panels as they were.

The list includes local sessions from all projects, ordered by saved
modification time. Search matches titles, recent-message summaries, directories,
and session IDs. Select a row to read its conversation. **Refresh sessions**
reloads the on-disk history.

Compact rows show the agent icon, title, project name, and modification time.
Hover for the full path, summary, and session ID. Each row uses the workspace
color palette and stripe style. Sessions with the same project path share a
color, including across agents; colors stay stable while the window is open.
The list takes the remaining height above a compact conversation preview.
Drag the divider to give either section more space.
On first opening, the panel uses about a quarter of the window width. Resizing
the panel is retained when closing and reopening it within the same window.

To resume a session, select it and click **Resume in new tab**:

- **Claude: Resume in new tab** starts `claude --resume <UUID>` in the selected
  session's project directory, preserving the running agent's configuration
  directory. The current tab and its draft remain intact. Claude's in-app
  `/resume <UUID>` searches the current project and can report "not found" for
  sessions from other projects.
- **Codex: Resume in new tab** starts `codex resume <UUID>` in the selected
  session's project directory, preserving the running agent's `CODEX_HOME` or
  default home. The current tab and its draft remain intact.
- **OpenCode:** `opencode --session <ses_ID>`.
- **Antigravity:** `agy --conversation <UUID>`.
- **Cline CLI:** `cline --id <session ID> --tui`.
- **Gemini CLI:** `gemini --resume <UUID>`. Gemini resolves sessions per project,
  so the saved project directory is required. Gemini CLI 0.62.0 was observed to
  delete a resumed session's transcript at its next launch in that project when
  no new message had been sent after resuming.

All six agents open a tab in the saved project directory and preserve the
original tab and draft.
On Linux, OpenCode retains its XDG/config overrides,
Antigravity retains its home, Gemini CLI retains `GEMINI_CLI_HOME`, and Cline retains its directory overrides and
`--config` / `--data-dir` arguments, including isolated sandbox storage.
Automatic window restoration also retains Gemini and Cline storage overrides
captured from their running process.

Another session can be opened while the focused agent is working or waiting for
input; the original tab remains untouched. The session ID remains visible for
manual use.

## Session Flow

Right-click an identified, idle Claude Code, Codex, or OpenCode terminal and
choose **Fork session** to split that pane into left and right halves. The
original session stays on the left; the new native session opens on the right.
On Windows, open the menu with Ctrl+right-click or the Menu key; a plain
right-click copies the selection or pastes.
Forked sessions start in YOLO mode, using the provider's automatic approval
option (and disabling Codex's sandbox).
The action is disabled when the installed tool or current session cannot safely
fork. A conversation fork shares the project directory; it does not create a Git
branch or worktree.

Click **Session Flow** at the bottom of the side panel, or press **Ctrl+Alt+B**,
to open the graph above the existing panes. It initially uses about a third of
the available height. The graph includes
known ancestors, siblings, and descendants. Separate families appear together;
opening several sessions in one family does not duplicate that graph. The
relationships belong to sessions, so different workspaces can show the same
family with independent camera positions.

- Scroll or pinch to zoom around the pointer; use **Fit** to see the whole graph.
- Drag empty space, hold Space while dragging, or use the middle mouse button
  to move the view. Dragging a node moves it and its connected
  layout without opening a session.
- Click an available node, or select it with the arrow keys and press Enter, to
  open it. A closed session resumes to the right of the last focused pane below
  the graph. An already open session focuses its existing terminal.
- Unavailable nodes retain their relationships and show a disabled mark; they
  cannot start a session. Closing the graph leaves the running terminals intact.

External lineage is currently imported from explicit Codex fork metadata.
Flowmux also records forks it performs and verifies. Other tools may not retain
enough metadata to recover forks made outside Flowmux; similar titles or prompt
text are not treated as relationship evidence. Gemini, agy, and Cline retain
their existing history/resume paths, but their **Fork session** action is
disabled. Remote Session Flow execution is not supported.

Launch confirmation requires the actual native session ID. If confirmation
times out, the operation is not automatically retried: it may already have
created a session. This version has no dedicated UI for resolving an unknown
operation. See the [design](agent-session-flow-design.md) and
[validation record](agent-session-flow-validation.md) for tested provider versions
and outstanding verification.

## Mentioning another agent in a chat tab

Typing `@` in a chat's composer lists the window's other open agents, chat tabs
and terminal agents alike, before the chat folder's files. Each has a short
name, such as `@codex`, numbered as `@codex-2` when several share one. A message
that mentions open agents goes to them instead of this chat's agent: a chat tab
takes it as a message, or queues it behind a running turn, and a terminal agent
receives it when it is idle. The message says which chat sent it and how to
answer there with `flowmux chat send --surface <chat>`, so the agent can reply.

## Codex goals in a chat tab

In a Codex chat, `/goal <objective>` sets a goal for the conversation. Codex
then begins turns of its own toward it until the goal is met, and each shows in
the chat as Codex's own turn. `/goal` shows the goal, `/goal pause` and
`/goal resume` stop and restart the work, and `/goal clear` removes it. Goal
changes Codex reports show below the composer. A Codex release without goals
refuses the command, and the chat says why.

## Check a completed chat turn

Right-click a completed reply and choose **Run check or compare PNGs…**.
Enter a local command such as `cargo test --locked` and choose **Run check**.
Flowmux starts it in the chat folder with your local account's access. Use only
commands and projects you trust. Arguments support quoting. Pipes, redirection
and variable expansion require an explicit shell. The command runs without
interactive input.

The result shows **Passed**, **Failed** or **Stopped**, the elapsed time and the
end of the output. An exit code of zero means the command succeeded.
**Compare PNGs** asks for two images and shows the pixels that changed.

The latest result stays with its turn in local history. Avoid secrets in
commands, output and images. Checks do not send a chat message. **Stop check**
interrupts a running check.

## History and limits

Titles come from native titles or the first user message. The summary is a recent conversation excerpt, not a generated
summary. Conversation previews include user/assistant text and supported image
placeholders;
tool payloads, system instructions, and reasoning are omitted. Antigravity shows
its native summary only: its full transcript uses binary protobuf records.
Resume the session to read the full conversation in agy.

History is read from Claude's `projects/*/*.jsonl` and Codex's
`sessions/YYYY/MM/DD/*.jsonl`, with Codex names from `session_index.jsonl`.
The additional native stores are:

| Agent | Default history store | Supported format |
|---|---|---|
| OpenCode | `~/.local/share/opencode/opencode.db` | Current SQLite `session`, `message`, and `part` tables |
| Antigravity | `~/.gemini/antigravity-cli/conversation_summaries.db` | Local workspace summaries |
| Cline CLI | `~/.cline/data/db/sessions.db`, or the SR build's `~/.cline-sr/data/db/sessions.db` when it is the newer store | CLI 3 sessions and their saved messages JSON |
| Gemini CLI | `~/.gemini/tmp/<project>/chats/session-*.jsonl` | JSONL transcripts with the project's `.project_root` |

OpenCode's older JSON store, Cline's legacy VS Code task history, and Gemini CLI's
older single-file `session-*.json` transcripts are not read. Gemini titles use its
native summary when present; context-only transcripts that Gemini cannot resume are
hidden, and messages removed with its rewind remain visible in previews.
Archives and child/subagent sessions are excluded where the store identifies them.
Linux reads the running process's home/config directory overrides. Other platforms
use flowmux's environment. Remote SSH session history is not read from the local
machine.

File reads run outside the renderer. Claude/Codex/Gemini list scanning samples the beginning
and end of each transcript. Their previews show the latest 2 MiB of a transcript
and explicitly report when earlier content was omitted. Malformed/incomplete
JSONL records are skipped; a disappeared transcript reports a read error.
OpenCode previews read up to 1,000 recent parts / 2 MiB; Cline previews read a
saved messages artifact up to 2 MiB and report when it is too large. SQLite
connections are read-only, with no schema migrations. Missing stores show an
empty list; incompatible schemas report an error.
The agent's original files are never edited by the panel.

Focus/surface changes and refreshes invalidate pending results. Resume checks
the current target again after process inspection and validates UUIDs or
OpenCode’s `ses_` identifiers.
Launch commands quote paths and reject terminal control characters.
Only the newly created shell receives an automatically submitted command;
existing agent processes are never restarted or sent an automatic Enter.

The native commands are supported by
[Codex's CLI and slash-command reference](https://developers.openai.com/codex/cli/reference/).
