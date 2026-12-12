// SPDX-License-Identifier: GPL-3.0-or-later
use flowmux_vcs::review::{load, parse_patch, Scope};
use std::{path::Path, process::Command};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_AUTHOR_NAME", "JunsuChoi")
        .env("GIT_COMMITTER_NAME", "JunsuChoi")
        .env("GIT_AUTHOR_EMAIL", "jsuya.choi@samsung.com")
        .env("GIT_COMMITTER_EMAIL", "jsuya.choi@samsung.com")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{:?}: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}
fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-b", "main"]);
    dir
}
fn commit(root: &Path) {
    git(root, &["add", "--all"]);
    git(
        root,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "test: create review fixture",
        ],
    );
}

#[test]
fn empty_unborn_and_non_repository() {
    let dir = repo();
    assert!(load(dir.path(), Scope::WorkingTree)
        .unwrap()
        .files
        .is_empty());
    std::fs::write(dir.path().join("new.txt"), "first\n").unwrap();
    let snapshot = load(dir.path(), Scope::WorkingTree).unwrap();
    assert!(snapshot.files[0].untracked);
    assert!(snapshot
        .patch(&snapshot.files[0])
        .unwrap()
        .text
        .contains("+first"));
    git(dir.path(), &["add", "."]);
    let snapshot = load(dir.path(), Scope::Staged).unwrap();
    assert_eq!(snapshot.files.len(), 1);
    assert!(snapshot
        .patch(&snapshot.files[0])
        .unwrap()
        .text
        .contains("+first"));
    assert!(load(tempfile::tempdir().unwrap().path(), Scope::WorkingTree).is_err());
}

#[test]
fn short_line_diff_is_bounded_before_building_display_rows() {
    let dir = repo();
    let path = dir.path().join("many-lines.txt");
    // This is well below the byte limit but expensive as tagged GTK rows.
    std::fs::write(&path, "x\n".repeat(100_001)).unwrap();
    let snapshot = load(dir.path(), Scope::WorkingTree).unwrap();
    let Err(error) = snapshot.patch(&snapshot.files[0]) else {
        panic!("oversized diff must be rejected");
    };
    assert!(error.contains("100,000-line display limit"), "{error}");

    std::fs::write(path, "x\n".repeat(99_000)).unwrap();
    let snapshot = load(dir.path(), Scope::WorkingTree).unwrap();
    let patch = snapshot.patch(&snapshot.files[0]).unwrap();
    assert_eq!(patch.lines.last().unwrap().new, Some(99_000));
}

#[test]
fn configured_blank_context_keeps_comment_line_numbers() {
    let dir = repo();
    let root = dir.path();
    std::fs::write(root.join("lines.txt"), "old\n\nend\n").unwrap();
    commit(root);
    std::fs::write(root.join("lines.txt"), "new\n\nend\n").unwrap();
    git(root, &["config", "diff.suppressBlankEmpty", "true"]);
    let snapshot = load(root, Scope::WorkingTree).unwrap();
    let patch = snapshot.patch(&snapshot.files[0]).unwrap();
    let row = patch
        .lines
        .iter()
        .position(|line| line.text == " end")
        .unwrap();
    assert_eq!(
        (patch.lines[row].old, patch.lines[row].new),
        (Some(3), Some(3))
    );
    let note = flowmux_vcs::review::notes::Note::new(
        "blank-context".into(),
        &snapshot,
        &snapshot.files[0],
        &patch,
        Some(row..row + 1),
        "Check the last line",
    )
    .unwrap();
    assert_eq!(note.location, "old lines 3–3, new lines 3–3");
}

#[test]
fn staged_deletion_and_recreated_file_share_one_review_entry() {
    use flowmux_vcs::review::notes::{self, Note};
    let dir = repo();
    let root = dir.path();
    std::fs::write(root.join("recreated.txt"), "old\n").unwrap();
    commit(root);
    git(root, &["rm", "recreated.txt"]);
    std::fs::write(root.join("recreated.txt"), "new\n").unwrap();
    let snapshot = load(root, Scope::WorkingTree).unwrap();
    assert_eq!(
        snapshot.files.len(),
        1,
        "one path must have one selectable entry"
    );
    let file = &snapshot.files[0];
    let patch = snapshot.patch(file).unwrap();
    assert!(patch.text.contains("-old") && patch.text.contains("+new"));
    assert!(patch
        .lines
        .iter()
        .filter(|line| line.text.starts_with("--- ") || line.text.starts_with("+++ "))
        .all(|line| line.old.is_none() && line.new.is_none()));
    for (id, content, location) in [
        ("removed", "-old", "old lines 1–1"),
        ("added", "+new", "new lines 1–1"),
    ] {
        let row = patch
            .lines
            .iter()
            .position(|line| line.text == content)
            .unwrap();
        let note = Note::new(
            id.into(),
            &snapshot,
            file,
            &patch,
            Some(row..row + 1),
            "Review this change",
        )
        .unwrap();
        assert_eq!(note.location, location);
        assert!(notes::validate(root, &[note]).unwrap().is_empty());
    }
    let staged = load(root, Scope::Staged).unwrap();
    assert!(!staged
        .patch(&staged.files[0])
        .unwrap()
        .text
        .contains("+new"));
    let unstaged = load(root, Scope::Unstaged).unwrap();
    assert!(!unstaged
        .patch(&unstaged.files[0])
        .unwrap()
        .text
        .contains("-old"));
}

#[test]
fn scopes_rename_delete_binary_and_literal_paths() {
    let dir = repo();
    let root = dir.path();
    for name in [
        "a.txt",
        "deleted",
        "rename",
        "[literal]* 한글.txt",
        "--option",
    ] {
        std::fs::write(root.join(name), format!("old\n{name}\n")).unwrap();
    }
    commit(root);
    std::fs::write(root.join("a.txt"), "staged\nsecond\n").unwrap();
    git(root, &["add", "a.txt"]);
    std::fs::write(root.join("a.txt"), "unstaged\nsecond\n").unwrap();
    std::fs::write(root.join("[literal]* 한글.txt"), "literal\n").unwrap();
    std::fs::write(root.join("--option"), "option\n").unwrap();
    std::fs::remove_file(root.join("deleted")).unwrap();
    git(root, &["mv", "rename", "renamed"]);
    std::fs::write(root.join("image.bin"), [0, 1, 2, 3]).unwrap();
    let staged = load(root, Scope::Staged).unwrap();
    assert!(staged
        .patch(
            staged
                .files
                .iter()
                .find(|f| f.path == Path::new("a.txt"))
                .unwrap()
        )
        .unwrap()
        .text
        .contains("+staged"));
    let unstaged = load(root, Scope::Unstaged).unwrap();
    let patch = unstaged
        .patch(
            unstaged
                .files
                .iter()
                .find(|f| f.path == Path::new("a.txt"))
                .unwrap(),
        )
        .unwrap();
    assert!(patch.text.contains("-staged") && patch.text.contains("+unstaged"));
    let all = load(root, Scope::WorkingTree).unwrap();
    assert_eq!(all.files.len(), 6);
    for file in &all.files {
        let patch = all.patch(file).unwrap();
        match file.label().as_str() {
            "renamed" => assert!(patch.text.contains("rename from rename")),
            "image.bin" => assert!(patch.text.contains("Binary files")),
            "deleted" => assert!(patch.text.contains("deleted file")),
            name if name.starts_with("[literal]") => assert!(patch.text.contains("+literal")),
            "--option" => assert!(patch.text.contains("+option")),
            _ => assert!(
                patch.text.contains("+unstaged"),
                "{}: {}",
                file.label(),
                patch.text
            ),
        }
    }
}

#[test]
fn all_changes_includes_committed_dirty_and_new_files_without_duplicates() {
    let dir = repo();
    let root = dir.path();
    std::fs::write(root.join("shared"), "base\n").unwrap();
    commit(root);
    git(root, &["checkout", "-b", "feature"]);
    std::fs::write(root.join("shared"), "committed\n").unwrap();
    std::fs::write(root.join("committed-only"), "committed\n").unwrap();
    commit(root);
    std::fs::write(root.join("shared"), "working\n").unwrap();
    std::fs::write(root.join("new"), "new\n").unwrap();
    let snapshot = load(root, Scope::AllChanges(String::new())).unwrap();
    assert_eq!(snapshot.scope, Scope::AllChanges("main".into()));
    assert_eq!(snapshot.files.len(), 3);
    let file = snapshot
        .files
        .iter()
        .find(|f| f.label() == "shared")
        .unwrap();
    let patch = snapshot.patch(file).unwrap();
    assert!(patch.text.contains("-base") && patch.text.contains("+working"));
    assert!(!patch.text.contains("+committed"));
    assert!(snapshot
        .files
        .iter()
        .any(|f| f.label() == "new" && f.untracked));
}

#[test]
fn all_changes_before_first_commit_and_without_default_branch() {
    let dir = repo();
    std::fs::write(dir.path().join("new"), "new\n").unwrap();
    let snapshot = load(dir.path(), Scope::AllChanges(String::new())).unwrap();
    assert_eq!(snapshot.scope, Scope::AllChanges("HEAD".into()));
    assert_eq!(snapshot.files.len(), 1);
    commit(dir.path());
    git(dir.path(), &["branch", "-m", "custom"]);
    std::fs::write(dir.path().join("new"), "dirty\n").unwrap();
    assert_eq!(
        load(dir.path(), Scope::AllChanges(String::new()))
            .unwrap()
            .files
            .len(),
        1
    );
}

#[test]
fn comment_follows_code_when_unrelated_lines_change() {
    use flowmux_vcs::review::notes::{self, Note};
    let dir = repo();
    std::fs::write(dir.path().join("a"), "alpha\ntarget\nomega\n").unwrap();
    let snapshot = load(dir.path(), Scope::AllChanges(String::new())).unwrap();
    let file = &snapshot.files[0];
    let patch = snapshot.patch(file).unwrap();
    let row = patch
        .lines
        .iter()
        .position(|l| l.text == "+target")
        .unwrap();
    let note = Note::new(
        "note".into(),
        &snapshot,
        file,
        &patch,
        Some(row..row + 1),
        "Keep this readable",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("a"),
        "inserted\nalpha\ntarget\nchanged elsewhere\n",
    )
    .unwrap();
    let (updated, stale) = notes::refresh(dir.path(), &[note]).unwrap();
    assert!(stale.is_empty());
    assert_eq!(updated[0].location, "new lines 3–3");
    assert!(notes::prompt(dir.path(), &updated)
        .unwrap()
        .contains("new lines 3–3"));
    std::fs::write(
        dir.path().join("a"),
        "inserted\nalpha\nreplaced target\nchanged elsewhere\n",
    )
    .unwrap();
    assert_eq!(notes::validate(dir.path(), &updated).unwrap(), ["note"]);
}

#[test]
fn comment_tracks_indentation_and_partial_context_changes() {
    use flowmux_vcs::review::notes::{self, Note};
    let dir = repo();
    let root = dir.path();
    std::fs::write(
        root.join("a"),
        "first()\n    run()\nend_first()\nsecond()\n    run()\nend_second()\n",
    )
    .unwrap();
    let snapshot = load(root, Scope::WorkingTree).unwrap();
    let patch = snapshot.patch(&snapshot.files[0]).unwrap();
    let row = patch
        .lines
        .iter()
        .position(|l| l.text == "+    run()")
        .unwrap();
    let note = Note::new(
        "move".into(),
        &snapshot,
        &snapshot.files[0],
        &patch,
        Some(row..row + 1),
        "Check first call",
    )
    .unwrap();
    std::fs::write(
        root.join("a"),
        "inserted()\nfirst()\n        run()\nnew_end()\nsecond()\n    run()\nend_second()\n",
    )
    .unwrap();
    let (updated, stale) = notes::refresh(root, &[note]).unwrap();
    assert!(stale.is_empty());
    assert_eq!(updated[0].location, "new lines 3–3");
    assert_eq!(updated[0].excerpt, "+        run()\n");
}

#[test]
fn comment_tracks_context_becoming_added_code_without_following_deleted_copy() {
    use flowmux_vcs::review::notes::{self, Note};
    let dir = repo();
    let root = dir.path();
    std::fs::write(root.join("a"), "first\ntarget\nlast\n").unwrap();
    commit(root);
    std::fs::write(root.join("a"), "changed\ntarget\nlast\n").unwrap();
    let snapshot = load(root, Scope::WorkingTree).unwrap();
    let patch = snapshot.patch(&snapshot.files[0]).unwrap();
    let row = patch
        .lines
        .iter()
        .position(|l| l.text == " target")
        .unwrap();
    let note = Note::new(
        "move".into(),
        &snapshot,
        &snapshot.files[0],
        &patch,
        Some(row..row + 1),
        "Check target",
    )
    .unwrap();
    std::fs::write(root.join("a"), "changed\nlast\ninserted\ntarget\n").unwrap();
    let (updated, stale) = notes::refresh(root, &[note]).unwrap();
    assert!(stale.is_empty());
    assert_eq!(updated[0].location, "new lines 4–4");
    std::fs::write(root.join("a"), "changed\nlast\ninserted\n").unwrap();
    assert_eq!(notes::validate(root, &updated).unwrap(), ["move"]);
}

#[test]
fn multi_hunk_comment_ignores_changed_hunk_headers() {
    use flowmux_vcs::review::notes::{self, Note};
    let dir = repo();
    let root = dir.path();
    let original: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    std::fs::write(root.join("a"), &original).unwrap();
    commit(root);
    let changed = original
        .replace("line 3\n", "first change\n")
        .replace("line 27\n", "second change\n");
    std::fs::write(root.join("a"), &changed).unwrap();
    let snapshot = load(root, Scope::WorkingTree).unwrap();
    let patch = snapshot.patch(&snapshot.files[0]).unwrap();
    let start = patch
        .lines
        .iter()
        .position(|l| l.text == "+first change")
        .unwrap();
    let end = patch
        .lines
        .iter()
        .position(|l| l.text == "+second change")
        .unwrap()
        + 1;
    let note = Note::new(
        "range".into(),
        &snapshot,
        &snapshot.files[0],
        &patch,
        Some(start..end),
        "Review both changes",
    )
    .unwrap();
    assert!(note.excerpt.contains("@@"));
    std::fs::write(root.join("a"), format!("inserted\n{changed}")).unwrap();
    let (updated, stale) = notes::refresh(root, &[note]).unwrap();
    assert!(stale.is_empty());
    assert_eq!(updated[0].new_lines, Some((4, 28)));
    assert_eq!(updated[0].old_lines, Some((4, 27)));
    assert!(updated[0].excerpt.contains("+second change"));
}

#[test]
fn repeated_comment_context_is_not_guessed() {
    use flowmux_vcs::review::notes::{self, Note};
    let dir = repo();
    std::fs::write(dir.path().join("a"), "same\n").unwrap();
    let snapshot = load(dir.path(), Scope::WorkingTree).unwrap();
    let patch = snapshot.patch(&snapshot.files[0]).unwrap();
    let row = patch.lines.iter().position(|l| l.text == "+same").unwrap();
    let note = Note::new(
        "ambiguous".into(),
        &snapshot,
        &snapshot.files[0],
        &patch,
        Some(row..row + 1),
        "Which one?",
    )
    .unwrap();
    std::fs::write(dir.path().join("a"), "same\nsame\n").unwrap();
    assert_eq!(
        notes::validate(dir.path(), std::slice::from_ref(&note)).unwrap(),
        ["ambiguous"]
    );
    let (updated, obsolete) = notes::refresh(dir.path(), &[note]).unwrap();
    assert!(
        obsolete.is_empty(),
        "ambiguous feedback must not be deleted"
    );
    assert!(updated[0].needs_reattach);
    assert!(notes::prompt(dir.path(), &updated)
        .unwrap_err()
        .contains("Reattach"));
    std::fs::write(dir.path().join("a"), "inserted\nsame\n").unwrap();
    let (recovered, obsolete) = notes::refresh(dir.path(), &updated).unwrap();
    assert!(obsolete.is_empty());
    assert!(!recovered[0].needs_reattach);
    assert_eq!(recovered[0].new_lines, Some((2, 2)));
}

#[test]
fn branch_comparison_is_pinned_and_does_not_include_dirty_changes() {
    let dir = repo();
    let root = dir.path();
    std::fs::write(root.join("a"), "base\n").unwrap();
    commit(root);
    git(root, &["checkout", "-b", "feature"]);
    std::fs::write(root.join("a"), "feature\n").unwrap();
    commit(root);
    let snapshot = load(root, Scope::Branch("main".into())).unwrap();
    std::fs::write(root.join("a"), "later\n").unwrap();
    commit(root);
    let patch = snapshot.patch(&snapshot.files[0]).unwrap();
    assert!(patch.text.contains("+feature") && !patch.text.contains("+later"));
    assert!(load(root, Scope::Branch("--help".into())).is_err());
    assert!(load(root, Scope::Branch("missing".into())).is_err());
}

#[test]
fn symlinks_non_utf8_paths_and_ignored_files() {
    use std::os::unix::{ffi::OsStringExt, fs::symlink};
    let dir = repo();
    let root = dir.path();
    std::fs::write(root.join(".gitignore"), "ignored\n").unwrap();
    commit(root);
    std::fs::write(root.join("ignored"), "secret").unwrap();
    symlink("/outside/do-not-read", root.join("link")).unwrap();
    let name = if cfg!(target_os = "linux") {
        std::ffi::OsString::from_vec(b"odd\n\t\xff".to_vec())
    } else {
        std::ffi::OsString::from("odd\n\t한글")
    };
    std::fs::write(root.join(&name), "unicode 내용\n").unwrap();
    let snapshot = load(root, Scope::WorkingTree).unwrap();
    assert_eq!(snapshot.files.len(), 2);
    let link = snapshot
        .files
        .iter()
        .find(|f| f.path == Path::new("link"))
        .unwrap();
    assert!(snapshot.patch(link).unwrap().text.contains("symbolic link"));
    let odd = snapshot
        .files
        .iter()
        .find(|f| f.path != Path::new("link"))
        .unwrap();
    assert!(!odd.label().contains('\n'));
    assert!(snapshot.patch(odd).unwrap().text.contains("+unicode"));
}

#[test]
fn line_numbers_multiple_hunks_deletion_and_no_final_newline() {
    let patch = parse_patch("diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,2 +1,2 @@\n-old\n+new\n same\n@@ -50 +50,0 @@\n-delete\n\\ No newline at end of file\n");
    assert_eq!((patch.lines[4].old, patch.lines[4].new), (Some(1), None));
    assert_eq!((patch.lines[5].old, patch.lines[5].new), (None, Some(1)));
    assert_eq!((patch.lines[6].old, patch.lines[6].new), (Some(2), Some(2)));
    assert_eq!((patch.lines[8].old, patch.lines[8].new), (Some(50), None));
    assert_eq!((patch.lines[9].old, patch.lines[9].new), (None, None));
}

#[test]
fn many_files_large_patch_and_oversize_are_explicit() {
    let dir = repo();
    let root = dir.path();
    for i in 0..600 {
        std::fs::write(root.join(format!("file-{i:04}")), "new\n").unwrap();
    }
    let text = (0..20_000)
        .map(|i| format!("line {i} 한글\n"))
        .collect::<String>();
    std::fs::write(root.join("large"), &text).unwrap();
    let snapshot = load(root, Scope::WorkingTree).unwrap();
    assert_eq!(snapshot.files.len(), 601);
    let patch = snapshot
        .patch(
            snapshot
                .files
                .iter()
                .find(|f| f.path == Path::new("large"))
                .unwrap(),
        )
        .unwrap();
    assert!(patch.text.contains("+line 19999 한글"));
    let big = std::fs::File::create(root.join("oversize")).unwrap();
    big.set_len(9 * 1024 * 1024).unwrap();
    let snapshot = load(root, Scope::WorkingTree).unwrap();
    assert!(snapshot
        .patch(
            snapshot
                .files
                .iter()
                .find(|f| f.path == Path::new("oversize"))
                .unwrap()
        )
        .unwrap_err()
        .contains("limit"));
}

#[test]
fn comments_anchor_ranges_unicode_long_text_and_stale_files() {
    use flowmux_vcs::review::notes::{self, Note};
    let dir = repo();
    std::fs::write(dir.path().join("review.rs"), "before\ncontext\n").unwrap();
    std::fs::write(dir.path().join("binary"), [0, 1, 2]).unwrap();
    commit(dir.path());
    std::fs::write(dir.path().join("review.rs"), "after\ncontext\n").unwrap();
    std::fs::write(dir.path().join("binary"), [0, 1, 3]).unwrap();
    let snapshot = load(dir.path(), Scope::WorkingTree).unwrap();
    let file = snapshot
        .files
        .iter()
        .find(|f| f.path == Path::new("review.rs"))
        .unwrap();
    let patch = snapshot.patch(file).unwrap();
    assert!(Note::new("empty".into(), &snapshot, file, &patch, None, " \n").is_err());
    assert!(Note::new(
        "header".into(),
        &snapshot,
        file,
        &patch,
        Some(0..1),
        "comment"
    )
    .is_err());
    let first = patch
        .lines
        .iter()
        .position(|l| l.text == "-before")
        .unwrap();
    let note = Note::new(
        "range".into(),
        &snapshot,
        file,
        &patch,
        Some(first..first + 2),
        "짧은 리뷰\nSecond line",
    )
    .unwrap();
    assert_eq!(note.location, "old lines 1–1, new lines 1–1");
    assert_eq!(note.excerpt, "-before\n+after\n");
    let mut many = vec![note.clone(); 300];
    for (i, n) in many.iter_mut().enumerate() {
        n.id = i.to_string();
        n.text = "긴 리뷰 🧪\n".repeat(300);
    }
    assert!(notes::validate(dir.path(), &many).unwrap().is_empty());
    let prompt = notes::prompt(dir.path(), &many).unwrap();
    assert!(prompt.contains("300. review.rs"));
    assert!(!prompt.contains("짧은 리뷰"));
    assert!(prompt.contains("> -before\n> +after"));
    let binary = snapshot
        .files
        .iter()
        .find(|f| f.path == Path::new("binary"))
        .unwrap();
    let binary_note = Note::new(
        "binary".into(),
        &snapshot,
        binary,
        &snapshot.patch(binary).unwrap(),
        None,
        "binary review",
    )
    .unwrap();
    std::fs::write(dir.path().join("binary"), [0, 1, 4]).unwrap();
    assert_eq!(
        notes::validate(dir.path(), &[binary_note]).unwrap(),
        vec!["binary"]
    );
    std::fs::write(dir.path().join("review.rs"), "changed again\ncontext\n").unwrap();
    assert_eq!(notes::validate(dir.path(), &many).unwrap().len(), 300);
    let mut resolved = note;
    resolved.resolved = true;
    assert!(notes::validate(dir.path(), &[resolved.clone()])
        .unwrap()
        .is_empty());
    assert!(notes::prompt(dir.path(), &[resolved]).is_err());
    std::fs::remove_file(dir.path().join("review.rs")).unwrap();
    assert_eq!(notes::validate(dir.path(), &many).unwrap().len(), 300);
}

#[test]
fn reviews_across_many_files_and_scopes_validate_independently() {
    use flowmux_vcs::review::notes::{self, Note};
    let dir = repo();
    for i in 0..50 {
        std::fs::write(
            dir.path().join(format!("file-{i:02}.txt")),
            format!("original {i}\n"),
        )
        .unwrap();
    }
    commit(dir.path());
    for i in 0..50 {
        std::fs::write(
            dir.path().join(format!("file-{i:02}.txt")),
            format!("staged {i}\n"),
        )
        .unwrap();
    }
    git(dir.path(), &["add", "."]);
    std::fs::write(dir.path().join("file-00.txt"), "unstaged\n").unwrap();
    let staged = load(dir.path(), Scope::Staged).unwrap();
    let mut notes: Vec<_> = staged
        .files
        .iter()
        .enumerate()
        .map(|(i, file)| {
            Note::new(
                format!("staged-{i}"),
                &staged,
                file,
                &staged.patch(file).unwrap(),
                None,
                &if i % 2 == 0 {
                    "short".into()
                } else {
                    "다중 파일 리뷰\n".repeat(500)
                },
            )
            .unwrap()
        })
        .collect();
    let unstaged = load(dir.path(), Scope::Unstaged).unwrap();
    let file = &unstaged.files[0];
    notes.push(
        Note::new(
            "unstaged".into(),
            &unstaged,
            file,
            &unstaged.patch(file).unwrap(),
            None,
            "different scope",
        )
        .unwrap(),
    );
    assert!(notes::validate(dir.path(), &notes).unwrap().is_empty());
    std::fs::write(dir.path().join("file-00.txt"), "changed externally\n").unwrap();
    // Whole-file feedback remains attached when only the file contents change.
    assert!(notes::validate(dir.path(), &notes).unwrap().is_empty());
    let current = load(dir.path(), Scope::Unstaged).unwrap();
    let file = &current.files[0];
    notes[50] = Note::new(
        "unstaged".into(),
        &current,
        file,
        &current.patch(file).unwrap(),
        None,
        "reattached review",
    )
    .unwrap();
    assert!(notes::validate(dir.path(), &notes).unwrap().is_empty());
    assert!(notes::prompt(dir.path(), &notes)
        .unwrap()
        .contains("51. file-00.txt"));
}

#[test]
fn current_checkout_combines_git_states_and_refreshes_after_commit() {
    let dir = repo();
    let root = dir.path();
    for name in ["staged.txt", "unstaged.txt", "both.txt"] {
        std::fs::write(root.join(name), "original\n").unwrap();
    }
    commit(root);
    git(root, &["switch", "-c", "feature"]);
    std::fs::write(root.join("already-committed.txt"), "committed\n").unwrap();
    commit(root);
    let head = flowmux_vcs::review::checkout_revision(root).unwrap();
    assert_eq!(
        Some(&head),
        load(root, Scope::WorkingTree).unwrap().base.as_ref()
    );
    std::fs::write(root.join("staged.txt"), "staged only\n").unwrap();
    std::fs::write(root.join("both.txt"), "intermediate\n").unwrap();
    git(root, &["add", "staged.txt", "both.txt"]);
    std::fs::write(root.join("both.txt"), "final contents\n").unwrap();
    std::fs::write(root.join("unstaged.txt"), "unstaged only\n").unwrap();
    std::fs::write(root.join("new.txt"), "new file\n").unwrap();
    assert_eq!(
        flowmux_vcs::review::checkout_revision(root).unwrap(),
        format!("{head} (dirty)")
    );
    let current = load(root, Scope::WorkingTree).unwrap();
    assert_eq!(
        current.files.iter().map(|f| f.label()).collect::<Vec<_>>(),
        ["both.txt", "new.txt", "staged.txt", "unstaged.txt"]
    );
    let patch = current.patch(&current.files[0]).unwrap();
    assert!(patch.text.contains("-original") && patch.text.contains("+final contents"));
    assert!(!patch.text.contains("intermediate"));
    let unstaged = load(root, Scope::Unstaged).unwrap();
    assert!(!unstaged.files.iter().any(|f| f.label() == "staged.txt"));
    commit(root);
    assert!(load(root, Scope::WorkingTree).unwrap().files.is_empty());
}

#[test]
fn history_pages_are_fifty_newest_first_and_pinned_while_head_moves() {
    use flowmux_vcs::review::history;
    let dir = repo();
    let root = dir.path();
    assert!(history::load(root, None, 0).unwrap().commits.is_empty());
    std::fs::write(root.join("file"), "base\n").unwrap();
    commit(root);
    for i in 1..103 {
        git(
            root,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-m",
                &format!("commit {i}"),
            ],
        );
    }
    let first = history::load(root, None, 0).unwrap();
    assert_eq!(first.commits.len(), 50);
    assert_eq!(first.commits[0].subject, "commit 102");
    assert_eq!(first.commits[49].subject, "commit 53");
    assert!(first.has_more);
    git(
        root,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "new HEAD",
        ],
    );
    let second = history::load(root, first.tip.as_deref(), 50).unwrap();
    assert_eq!(second.commits.len(), 50);
    assert_eq!(second.commits[0].subject, "commit 52");
    assert_eq!(second.commits[49].subject, "commit 3");
    assert!(second.has_more);
    let last = history::load(root, first.tip.as_deref(), 100).unwrap();
    assert_eq!(last.commits.len(), 3);
    assert!(!last.has_more);
    let ids: std::collections::HashSet<_> = first
        .commits
        .iter()
        .chain(&second.commits)
        .chain(&last.commits)
        .map(|c| &c.oid)
        .collect();
    assert_eq!(ids.len(), 103);
    assert_eq!(
        history::load(root, None, 0).unwrap().commits[0].subject,
        "new HEAD"
    );
    assert!(history::load(root, Some("--all"), 0).is_err());
    assert!(history::load(tempfile::tempdir().unwrap().path(), None, 0).is_err());
}

#[test]
fn commit_reviews_are_immutable_and_support_root_rename_delete_and_merge() {
    use flowmux_vcs::review::notes::{self, Note};
    let dir = repo();
    let root = dir.path();
    std::fs::write(root.join("original"), "original content\n").unwrap();
    std::fs::write(root.join("deleted"), "delete me\n").unwrap();
    commit(root);
    let first = load(root, Scope::Commit("HEAD".into())).unwrap();
    assert_eq!(first.files.len(), 2);
    assert_eq!(
        first.tip.as_ref(),
        match &first.scope {
            Scope::Commit(oid) => Some(oid),
            _ => None,
        }
    );
    assert!(first
        .patch(&first.files[0])
        .unwrap()
        .text
        .contains("+delete me"));
    git(root, &["mv", "original", "renamed"]);
    std::fs::remove_file(root.join("deleted")).unwrap();
    commit(root);
    let snapshot = load(root, Scope::Commit("HEAD".into())).unwrap();
    assert_eq!(snapshot.files[0].status, "D");
    assert!(snapshot.files[1].status.starts_with('R'));
    let patch = snapshot.patch(&snapshot.files[0]).unwrap();
    let note = Note::new(
        "commit-note".into(),
        &snapshot,
        &snapshot.files[0],
        &patch,
        None,
        "Restore this file",
    )
    .unwrap();
    std::fs::write(root.join("renamed"), "staged content\n").unwrap();
    git(root, &["add", "renamed"]);
    std::fs::write(root.join("renamed"), "working content\n").unwrap();
    assert_eq!(snapshot.patch(&snapshot.files[0]).unwrap(), patch);
    assert!(notes::validate(root, std::slice::from_ref(&note))
        .unwrap()
        .is_empty());
    let prompt = notes::prompt(root, &[note]).unwrap();
    assert!(prompt.contains(snapshot.tip.as_ref().unwrap()));
    assert!(prompt.contains("Do not amend or rewrite"));
    assert!(!prompt.contains("Review target: Unstaged + Staged"));
    commit(root);
    git(root, &["checkout", "-b", "side"]);
    std::fs::write(root.join("side-file"), "side\n").unwrap();
    commit(root);
    git(root, &["checkout", "main"]);
    std::fs::write(root.join("main-file"), "main\n").unwrap();
    commit(root);
    git(
        root,
        &[
            "-c",
            "commit.gpgsign=false",
            "merge",
            "--no-ff",
            "side",
            "-m",
            "merge fixture",
        ],
    );
    let merged = load(root, Scope::Commit("HEAD".into())).unwrap();
    assert_eq!(
        merged.files.iter().map(|f| f.label()).collect::<Vec<_>>(),
        ["side-file"]
    );
    assert!(load(root, Scope::Commit("--help".into())).is_err());
    // Advancing HEAD and changing/deleting current files does not move the review.
    assert_eq!(
        load(root, snapshot.scope.clone())
            .unwrap()
            .patch(&snapshot.files[0])
            .unwrap(),
        patch
    );
}

#[test]
fn uncommitted_feedback_identifies_combined_changes_and_rejects_mixed_scopes() {
    use flowmux_vcs::review::notes::{self, Note};
    let dir = repo();
    let root = dir.path();
    std::fs::write(root.join("a"), "old\n").unwrap();
    commit(root);
    std::fs::write(root.join("a"), "staged\n").unwrap();
    git(root, &["add", "a"]);
    std::fs::write(root.join("a"), "unstaged\n").unwrap();
    std::fs::write(root.join("staged-only"), "staged only\n").unwrap();
    git(root, &["add", "staged-only"]);
    std::fs::write(root.join("new"), "untracked\n").unwrap();
    let snapshot = load(root, Scope::WorkingTree).unwrap();
    assert_eq!(
        snapshot.files.iter().map(|f| f.label()).collect::<Vec<_>>(),
        ["a", "new", "staged-only"]
    );
    let patch = snapshot.patch(&snapshot.files[0]).unwrap();
    assert!(patch.text.contains("+unstaged"));
    let note = Note::new(
        "working".into(),
        &snapshot,
        &snapshot.files[0],
        &patch,
        None,
        "Check uncommitted code",
    )
    .unwrap();
    let prompt = notes::prompt(root, std::slice::from_ref(&note)).unwrap();
    assert!(prompt.contains("Review target: Unstaged + Staged"));
    assert!(prompt.contains("Preserve the existing staging choices"));
    let committed = load(root, Scope::Commit("HEAD".into())).unwrap();
    let other = Note::new(
        "committed".into(),
        &committed,
        &committed.files[0],
        &committed.patch(&committed.files[0]).unwrap(),
        None,
        "Check committed code",
    )
    .unwrap();
    assert!(notes::prompt(root, &[note, other])
        .unwrap_err()
        .contains("one review scope"));
}

#[test]
fn shallow_history_does_not_misrepresent_its_boundary_as_a_root_commit() {
    let dir = repo();
    let root = dir.path();
    std::fs::write(root.join("file"), "first\n").unwrap();
    commit(root);
    std::fs::write(root.join("file"), "second\n").unwrap();
    commit(root);
    let shallow = tempfile::tempdir().unwrap();
    git(
        shallow.path(),
        &[
            "clone",
            "--depth",
            "1",
            "--no-local",
            root.to_str().unwrap(),
            "clone",
        ],
    );
    assert!(
        load(&shallow.path().join("clone"), Scope::Commit("HEAD".into())).is_err(),
        "a missing parent must report an error, not fabricate an all-added diff"
    );
}

#[test]
fn commit_snapshot_keeps_full_message_and_working_tree_has_none() {
    let dir = repo();
    let root = dir.path();
    std::fs::write(root.join("file"), "content\n").unwrap();
    git(root, &["add", "."]);
    let message =
        "feat: 커밋 메시지\n\nFirst paragraph with <literal> & text.\n\nSecond paragraph.";
    git(
        root,
        &["-c", "commit.gpgsign=false", "commit", "-m", message],
    );
    let snapshot = load(root, Scope::Commit("HEAD".into())).unwrap();
    assert_eq!(snapshot.commit_message.as_deref(), Some(message));
    assert!(load(root, Scope::WorkingTree)
        .unwrap()
        .commit_message
        .is_none());
}
