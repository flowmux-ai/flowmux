<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Code Review

Open the pane's top-right **… → Code Review** menu, click the side panel's Code Review icon
right of AI usage, or press **Ctrl+Alt+E**
for the focused pane. The review stays inside that pane, including split layouts.
Other panes remain visible and usable. Use the same icon, menu item, or shortcut
again to return to that pane's previous tab. The back arrow or **Escape** also
returns without stopping its process. Toggling preserves unfinished comments.

## Choose changes to review

The review uses the selected pane's current Git checkout (or its active
editor's project path). In an SSH workspace, it reads the remote checkout
through the existing connection; Git must be installed on that host.
The path (and SSH host) is shown above the files. It compares the
working tree with **HEAD**, including staged edits, unstaged edits, and new
untracked files in one list. The default **Unstaged + Staged** selection shows
this combined comparison. A file with both staged and unstaged edits appears
once with its net change.

Use the dropdown beside **Code Review** to select a commit from the current
branch's history. Each row shows a short commit ID and subject. The newest 50
commits load first; **Load 50 more** adds older ones. **Refresh changes** reads
the history again.

Selecting a commit shows only that commit's changed files and diffs against
its first parent. A root commit is compared with an empty tree. Merge commits
use their first parent. Reviewing history does not switch branches or change
the checkout. Save or cancel an unfinished comment before changing the
selection.
Each commit and the uncommitted comparison keep separate comments, counts,
and Send batches. Refreshing or toggling Code Review keeps the selected commit.

Use **Refresh changes** after changing files or Git state. Reopening also refreshes the
comparison. Changing the pane's directory and reopening selects that checkout;
an unfinished comment is preserved until saved or cancelled. Reviews in separate
panes keep their own navigation, even when they point at the same repository.

Select or filter a file. The diff shows old and new line numbers, changed lines
and Git's descriptions of binary, rename, mode, and symlink changes. With the
diff focused, **n / p** moves between hunks.

## Comment where you read

Click a line, or **Shift**-click a second one to select a range. Then click **Line
comment** or press **c**. Use **File comment** for feedback on the entire file.
The comment box opens at the bottom of the review. **Ctrl/Cmd+Enter** saves;
**Cancel** or **Escape** cancels. Without an open comment, **Escape** closes the
comment list first, then the review.

Saved comments appear below the code they refer to, with **Edit** and
**Delete**. Files with comments have a dot in the file list. **Comments** lists
them all and jumps to a comment's file and line. The same list has **Reload saved
comments** and **Remove all comments**, which deletes the comments of the
selected comparison.

A comment follows its code when other lines shift, using nearby lines to tell
repeated code apart. If the code changed or matches more than one place, the
comment stays and shows **Code changed · review this comment**. Select the right
lines and click **Reattach**, or delete the comment. Sending leaves these comments
out and removes them.

Comments are saved on this computer in `review-notes.json` in the desktop
profile. They do not modify repository files or Git's index. Review panes and
windows of the same checkout share them. SSH comments are kept separately for
each connection target and checkout path and survive reconnection.

An unfinished comment is kept when you switch tabs or leave the review. Closing
its tab or Flowmux brings the comment forward so you can save or cancel it. A
forced process termination loses the unfinished text.

## Send feedback

Choose where the feedback goes in the list beside **Send**, then click **Send**:

- **An agent** in a terminal of the same workspace. It must be idle or done, with
  an empty prompt. Flowmux pastes the comments and presses Enter.
- **A chat**. The comments are added to its message box, so you can edit them
  before sending.
- **Copy feedback**, for any other program.

Flowmux reads the diff again before sending. It does not send to an agent that
is working, waits for approval, has ended, or already has text in its prompt.
The comments stay saved, so you can send them again. See
[SSH workspaces](ssh-workspaces.md#code-review) for remote agents.

Uncommitted feedback identifies **Unstaged + Staged**, compares against HEAD,
and asks the agent to preserve existing staging choices. Commit feedback
includes the full commit ID, explains that line numbers refer to historical
code, and asks the agent to locate the corresponding current code before
making corrections without rewriting the reviewed commit. Only comments from
the selected comparison are sent or copied. Historical comments remain tied
to their commit when the working tree changes or HEAD advances.

## Limits

Git commands stop after 20 seconds, and a diff can be up to 4 MiB. A local review
accepts up to 500 untracked files and previews each one up to 512 KiB. Larger
and binary files are listed without their contents. Untracked symlinks are never
followed.
