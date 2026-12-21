// SPDX-License-Identifier: GPL-3.0-or-later

//! Taking an agent's edits to one file back out, from the diffs its turn showed.

#[cfg(test)]
use std::path::Path;

const PARTIAL_HUNK: &str = "@@ within lines";

/// A diff line saying the line before it ends a file without a line break.
const NO_NEWLINE: &str = "\\ No newline at end of file";

/// One hunk of a diff: the lines it takes out and puts in.
#[derive(Default)]
struct Hunk<'a> {
    old: Vec<&'a str>,
    new: Vec<&'a str>,
    /// Its lines are parts of lines, as an edit of a string within a line shows.
    partial: bool,
    /// The old or new side's last line ends the file without a line break.
    old_open: bool,
    new_open: bool,
}

/// The hunks of `diff`, in order. Lines before a unified diff's first hunk are its file
/// headers.
fn hunks(diff: &str) -> Vec<Hunk<'_>> {
    let has_hunks = diff.lines().any(|line| line.starts_with("@@"));
    let mut hunks = Vec::new();
    let mut current: Option<Hunk> = (!has_hunks).then(Hunk::default);
    // The side of the line before, for a NO_NEWLINE that follows it.
    let mut last = ' ';
    for line in diff.lines() {
        if line.starts_with("@@") {
            hunks.extend(current.replace(Hunk {
                partial: line == PARTIAL_HUNK,
                ..Hunk::default()
            }));
            continue;
        }
        // A file made empty was saved as this header alone; it is not a removed line.
        if !has_hunks && line == "--- /dev/null" {
            continue;
        }
        let Some(hunk) = current.as_mut() else {
            continue;
        };
        if line == NO_NEWLINE {
            hunk.old_open |= last != '+';
            hunk.new_open |= last != '-';
            continue;
        }
        match line.split_at_checked(1) {
            Some(("-", text)) => {
                hunk.old.push(text);
                last = '-';
            }
            Some(("+", text)) => {
                hunk.new.push(text);
                last = '+';
            }
            Some((" ", text)) => {
                hunk.old.push(text);
                hunk.new.push(text);
                last = ' ';
            }
            // A context line whose trailing space an editor dropped.
            _ if line.is_empty() => {
                hunk.old.push("");
                hunk.new.push("");
                last = ' ';
            }
            _ => {}
        }
    }
    hunks.extend(current);
    // A write that changed nothing leaves an empty diff; it has nothing to undo.
    hunks.retain(|hunk| !hunk.old.is_empty() || !hunk.new.is_empty());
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
        for hunk in hunks(diff).into_iter().rev() {
            let (added_only, removed_only) = (hunk.old.is_empty(), hunk.new.is_empty());
            let (mut old, new) = (hunk.old.join("\n"), hunk.new.join("\n"));
            if removed_only {
                // Only a whole file that was emptied can take its lines back.
                if !text.trim().is_empty() {
                    return None;
                }
                if !hunk.old_open {
                    old.push('\n');
                }
                text = old;
                continue;
            }
            let mut at = unique_place(&text, &new, hunk.partial)?;
            let mut end = at + new.len();
            // Lines that were only added go with their line break.
            if added_only && !hunk.partial {
                if text[end..].starts_with('\n') {
                    end += 1;
                } else if text[..at].ends_with('\n') {
                    at -= 1;
                }
            }
            // A change to whether the file's last line has a line break is undone too.
            match (hunk.old_open, hunk.new_open) {
                (false, true) if !added_only => {
                    if end != text.len() {
                        return None;
                    }
                    old.push('\n');
                }
                (true, false) if !added_only => {
                    if &text[end..] != "\n" {
                        return None;
                    }
                    end += 1;
                }
                _ => {}
            }
            text.replace_range(at..end, &old);
        }
    }
    Some(text)
}

/// Where `block` appears in `text` just once: as whole lines, or, for a hunk of `partial`
/// lines, anywhere at all, as an edit of part of a line leaves it.
fn unique_place(text: &str, block: &str, partial: bool) -> Option<usize> {
    // Every place, overlapping ones too: `a\na` appears twice in `a\na\na`.
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = text.get(from..).and_then(|rest| rest.find(block)) {
        let at = from + at;
        found.push(at);
        from = at + text[at..].chars().next().map_or(1, char::len_utf8);
    }
    let whole: Vec<usize> = found
        .iter()
        .copied()
        .filter(|&at| {
            (at == 0 || text[..at].ends_with('\n'))
                && matches!(text[at + block.len()..].chars().next(), None | Some('\n'))
                // An empty line is not the end of a file that ends with a line break.
                && !(block.is_empty() && at == text.len() && text.ends_with('\n'))
        })
        .collect();
    // A part of a line can also be a whole other line; it must appear just once anywhere.
    match (partial, whole.as_slice(), found.as_slice()) {
        (true, _, [at]) | (false, [at], _) => Some(*at),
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
#[cfg(test)]
fn deleted(diffs: &[&str]) -> bool {
    diffs.last().is_some_and(|diff| {
        let hunks = hunks(diff);
        !hunks.is_empty()
            && hunks
                .iter()
                .all(|hunk| !hunk.old.is_empty() && hunk.new.is_empty())
    })
}

/// Takes the edits back out of `path`, removing a file they created and restoring one they
/// deleted.
#[cfg(test)]
fn undo_file(path: &Path, diffs: &[&str]) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && deleted(diffs) => {
            String::new()
        }
        Err(error) => return Err(format!("Could not read the file: {error}")),
    };
    match reverse(&text, diffs)? {
        Some(value) => std::fs::write(path, value),
        None => std::fs::remove_file(path),
    }
    .map_err(|e| e.to_string())
}

pub(super) fn reverse(text: &str, diffs: &[&str]) -> Result<Option<String>, String> {
    // Diffs hold lines without their carriage returns: the file is matched as LF, and written
    // back with the line endings it had before the first change. A diff's header says which,
    // even for a file emptied or one whose endings the change switched; a turn's first diff
    // without one involved no CRLF; with no header at all, the file's own endings stand.
    const CRLF_HEADER: &str = "# CRLF line endings";
    const LF_HEADER: &str = "# LF line endings";
    let endings = |diff: &str| {
        diff.lines()
            .take_while(|line| !line.starts_with("@@"))
            .find_map(|line| match line {
                CRLF_HEADER => Some(true),
                LF_HEADER => Some(false),
                _ => None,
            })
    };
    let crlf = match diffs.first().and_then(|diff| endings(diff)) {
        Some(crlf) => crlf,
        None if diffs.iter().any(|diff| endings(diff).is_some()) => false,
        None => text.contains("\r\n"),
    };
    let text = text.replace("\r\n", "\n");
    let undone = undo_edits(&text, diffs).ok_or(
        "The file changed since, or its changes were too long to keep, so they cannot be undone here.",
    )?;
    let undone = if crlf {
        undone.replace('\n', "\r\n")
    } else {
        undone
    };
    if undone.trim().is_empty() && created(diffs) {
        return Ok(None);
    }
    Ok(Some(undone))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_that_changed_nothing_is_skipped() {
        // An earlier edit still comes out; the no-op write after it changes nothing.
        let edit = "@@\n-a\n+b\n";
        assert_eq!(undo_edits("b\n", &[edit, ""]).unwrap(), "a\n");
        assert_eq!(undo_edits("", &[""]).unwrap(), "");
    }

    #[test]
    fn a_file_gets_back_whether_its_last_line_had_a_line_break() {
        // "one" became "one\ntwo\n", and "one\n" became "one".
        let added = "@@\n-one\n\\ No newline at end of file\n+one\n+two\n";
        assert_eq!(undo_edits("one\ntwo\n", &[added]).unwrap(), "one");
        let cut = "@@\n-one\n+one\n\\ No newline at end of file\n";
        assert_eq!(undo_edits("one", &[cut]).unwrap(), "one\n");
        // A last line without a break that stayed the same keeps that.
        let same = "@@\n-a\n+b\n c\n\\ No newline at end of file\n";
        assert_eq!(undo_edits("b\nc", &[same]).unwrap(), "a\nc");
        // A file emptied takes its lines back as they ended.
        assert_eq!(
            undo_edits("", &["@@\n-one\n\\ No newline at end of file\n"]).unwrap(),
            "one"
        );
    }

    #[test]
    fn an_lf_file_a_change_made_crlf_comes_back_as_lf() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("unix.txt");
        std::fs::write(&path, "one\r\nTHREE\r\n").unwrap();
        undo_file(&path, &["# LF line endings\n@@\n one\n-two\n+THREE\n"]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
    }

    #[test]
    fn an_emptied_crlf_file_comes_back_with_crlf() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("windows.txt");
        std::fs::write(&path, "").unwrap();
        undo_file(&path, &["# CRLF line endings\n@@\n-one\n-two\n"]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\r\ntwo\r\n");
    }

    #[test]
    fn a_crlf_file_is_undone_and_keeps_its_line_endings() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("windows.txt");
        std::fs::write(&path, "one\r\nTHREE\r\n").unwrap();
        undo_file(&path, &["@@\n one\n-two\n+THREE\n"]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\r\ntwo\r\n");
    }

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
        // A part of a line that is also another whole line is not one place to undo.
        assert_eq!(
            undo_edits("let bar = 1;\nbar\n", &["@@ within lines\n-foo\n+bar\n"]),
            None
        );
        // A whole-line change the user has edited since is left alone.
        assert_eq!(undo_edits("let bar = 1;\n", &["@@\n-foo\n+bar\n"]), None);
        // Lines that repeat, overlapping, are not one place to undo.
        assert_eq!(
            undo_edits("a\na\na\n", &["@@ -2,2 +2,2 @@\n-b\n+a\n a\n"]),
            None
        );
        // A line made blank, alone in its hunk, comes back where the only blank line is.
        assert_eq!(
            undo_edits("a\n\nb\n", &["@@\n-foo\n+\n"]).unwrap(),
            "a\nfoo\nb\n"
        );
        assert_eq!(undo_edits("\n", &["@@\n-foo\n+\n"]).unwrap(), "foo\n");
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
