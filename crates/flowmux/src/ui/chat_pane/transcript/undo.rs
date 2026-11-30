// SPDX-License-Identifier: GPL-3.0-or-later

//! Taking an agent's edits to one file back out, from the diffs its turn showed.

use std::path::Path;

use flowmux_state::chat_history::PARTIAL_HUNK;

/// The old and new sides of each hunk of `diff`, in order, and whether its lines are parts of
/// lines. Lines before a unified diff's first hunk are its file headers.
fn hunks(diff: &str) -> Vec<(Vec<&str>, Vec<&str>, bool)> {
    let has_hunks = diff.lines().any(|line| line.starts_with("@@"));
    let mut hunks = Vec::new();
    let mut current: Option<(Vec<&str>, Vec<&str>, bool)> =
        (!has_hunks).then(|| (Vec::new(), Vec::new(), false));
    for line in diff.lines() {
        if line.starts_with("@@") {
            hunks.extend(current.replace((Vec::new(), Vec::new(), line == PARTIAL_HUNK)));
            continue;
        }
        // A file made empty was saved as this header alone; it is not a removed line.
        if !has_hunks && line == "--- /dev/null" {
            continue;
        }
        let Some((old, new, _)) = current.as_mut() else {
            continue;
        };
        match line.split_at_checked(1) {
            Some(("-", text)) => old.push(text),
            Some(("+", text)) => new.push(text),
            Some((" ", text)) => {
                old.push(text);
                new.push(text);
            }
            // A context line whose trailing space an editor dropped.
            _ if line.is_empty() => {
                old.push("");
                new.push("");
            }
            _ => {}
        }
    }
    hunks.extend(current);
    hunks
}

/// `text` with `diffs` taken back out, the latest first. `None` when a change is cut short or
/// no longer appears in `text` exactly once, so undoing it could change the wrong lines.
pub(super) fn undo_edits(text: &str, diffs: &[&str]) -> Option<String> {
    let mut text = text.to_owned();
    for diff in diffs.iter().rev() {
        if diff.contains("\n… (truncated)") {
            return None;
        }
        for (old, new, partial) in hunks(diff).into_iter().rev() {
            let (added_only, removed_only) = (old.is_empty(), new.is_empty());
            let (old, new) = (old.join("\n"), new.join("\n"));
            if removed_only {
                // Only a whole file that was emptied can take its lines back.
                if !text.trim().is_empty() {
                    return None;
                }
                text = old + "\n";
                continue;
            }
            let mut at = unique_place(&text, &new, partial)?;
            let mut end = at + new.len();
            // Lines that were only added go with their line break.
            if added_only && !partial {
                if text[end..].starts_with('\n') {
                    end += 1;
                } else if text[..at].ends_with('\n') {
                    at -= 1;
                }
            }
            text.replace_range(at..end, &old);
        }
    }
    Some(text)
}

/// Where `block` appears in `text` just once: as whole lines if it does so anywhere, or else,
/// for a hunk of `partial` lines, inside a line, as an edit of part of a line leaves it.
fn unique_place(text: &str, block: &str, partial: bool) -> Option<usize> {
    let found: Vec<usize> = text.match_indices(block).map(|(at, _)| at).collect();
    let whole: Vec<usize> = found
        .iter()
        .copied()
        .filter(|&at| {
            (at == 0 || text[..at].ends_with('\n'))
                && matches!(text[at + block.len()..].chars().next(), None | Some('\n'))
        })
        .collect();
    match (whole.as_slice(), found.as_slice()) {
        ([at], _) => Some(*at),
        ([], [at]) if partial => Some(*at),
        _ => None,
    }
}

/// Whether `diffs` made `path` from nothing, so undoing them removes it. Only a diff headed as
/// made from nothing says so: one that only adds lines may have filled an empty file.
fn created(diffs: &[&str]) -> bool {
    diffs.first().is_some_and(|diff| {
        diff.lines()
            .take_while(|line| !line.starts_with("@@"))
            .any(|line| line == "--- /dev/null")
    })
}

/// Whether the last of `diffs` removed every line of the file, so the file may be gone.
fn deleted(diffs: &[&str]) -> bool {
    diffs.last().is_some_and(|diff| {
        let hunks = hunks(diff);
        !hunks.is_empty()
            && hunks
                .iter()
                .all(|(old, new, _)| !old.is_empty() && new.is_empty())
    })
}

/// Takes the edits back out of `path`, removing a file they created and restoring one they
/// deleted.
pub(super) fn undo_file(path: &Path, diffs: &[&str]) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && deleted(diffs) => {
            String::new()
        }
        Err(error) => return Err(format!("Could not read the file: {error}")),
    };
    let undone = undo_edits(&text, diffs).ok_or(
        "The file changed since, or its changes were too long to keep, so they cannot be undone here.",
    )?;
    if undone.trim().is_empty() && created(diffs) {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("Could not remove the file: {error}"))
            }
            _ => Ok(()),
        };
    }
    std::fs::write(path, undone).map_err(|error| format!("Could not write the file: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deleted_file_comes_back_but_a_missing_edited_one_does_not() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("gone.txt");
        undo_file(&path, &["@@\n-one\n-two\n"]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
        let missing = directory.path().join("missing.txt");
        assert!(undo_file(&missing, &["@@\n-one\n+two\n"]).is_err());
        assert!(!missing.exists());
    }

    #[test]
    fn an_edit_is_taken_back_out_where_it_still_is() {
        let text = "fn main() {\n    let a = 3;\n    run(a);\n}\n";
        let diff = "@@\n fn main() {\n-    let a = 1;\n+    let a = 3;\n     run(a);\n";
        assert_eq!(
            undo_edits(text, &[diff]).unwrap(),
            "fn main() {\n    let a = 1;\n    run(a);\n}\n"
        );
        // Two edits are undone latest first.
        let later = "@@\n-    run(a);\n+    run(a);\n+    log(a);\n";
        let text = "fn main() {\n    let a = 3;\n    run(a);\n    log(a);\n}\n";
        assert_eq!(
            undo_edits(text, &[diff, later]).unwrap(),
            "fn main() {\n    let a = 1;\n    run(a);\n}\n"
        );
    }

    #[test]
    fn a_change_no_longer_there_or_cut_short_is_left_alone() {
        let diff = "@@\n-a\n+b\n";
        assert_eq!(undo_edits("c\n", &[diff]), None);
        assert_eq!(undo_edits("b\nb\n", &[diff]), None);
        assert_eq!(undo_edits("b\n", &["@@\n-a\n+b\n… (truncated)"]), None);
        // A whole line wins over the same text inside another line.
        assert_eq!(undo_edits("abc\nb\n", &[diff]).unwrap(), "abc\na\n");
        // Part of a line, as Claude edits it, is undone where it alone appears.
        assert_eq!(
            undo_edits("let bar = 1;\n", &["@@ within lines\n-foo\n+bar\n"]).unwrap(),
            "let foo = 1;\n"
        );
        // A whole-line change the user has edited since is left alone.
        assert_eq!(undo_edits("let bar = 1;\n", &["@@\n-foo\n+bar\n"]), None);
        // A line made blank comes back; added lines go with their line breaks.
        assert_eq!(
            undo_edits("a\n\nc\n", &["@@\n a\n-b\n+\n c\n"]).unwrap(),
            "a\nb\nc\n"
        );
        assert_eq!(
            undo_edits("keep\nadded\nend\n", &["@@\n+added\n"]).unwrap(),
            "keep\nend\n"
        );
        let unified = "@@ -1 +1 @@\n-timeout=10\n+timeout=20\n";
        assert_eq!(undo_edits("timeout=200\n", &[unified]), None);
        // A unified diff's headers and line numbers are skipped.
        let unified = "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n";
        assert_eq!(undo_edits("b\n", &[unified]).unwrap(), "a\n");
    }

    #[test]
    fn a_file_the_agent_created_is_removed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("new.txt");
        std::fs::write(&path, "one\ntwo\n").unwrap();
        undo_file(&path, &["--- /dev/null\n@@\n+one\n+two\n"]).unwrap();
        assert!(!path.exists());
        // An empty file the agent made, saved with or without a hunk, is removed too.
        for diff in ["--- /dev/null\n", "--- /dev/null\n@@\n"] {
            std::fs::write(&path, "").unwrap();
            undo_file(&path, &[diff]).unwrap();
            assert!(!path.exists(), "{diff:?}");
        }
        // A file that was empty before stays, empty again.
        let empty = directory.path().join("__init__.py");
        std::fs::write(&empty, "payload\n").unwrap();
        undo_file(&empty, &["@@\n+payload\n"]).unwrap();
        assert_eq!(std::fs::read_to_string(&empty).unwrap(), "");
        let kept = directory.path().join("kept.txt");
        std::fs::write(&kept, "x\nB\n").unwrap();
        undo_file(&kept, &["@@\n x\n-b\n+B\n"]).unwrap();
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "x\nb\n");
    }
}
