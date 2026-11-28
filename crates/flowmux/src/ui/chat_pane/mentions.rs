// SPDX-License-Identifier: GPL-3.0-or-later

//! `@` mentions of the chat's files and folders, completed into their paths.

use std::path::Path;

use super::commands::{Entry, Owner};

/// Bounds the listing of a large folder that is not a Git checkout.
const MAX_LISTED: usize = 20_000;
const MAX_SHOWN: usize = 20;

/// The query of the `@` mention that ends at the caret, given the text before the caret.
/// An `@` inside a word, such as an email address, starts no mention.
pub(super) fn typed(before: &str) -> Option<&str> {
    let token = before.rsplit(char::is_whitespace).next()?;
    let query = token.strip_prefix('@')?;
    (!query.contains('@')).then_some(query)
}

/// The paths under `root`, relative to it, with a trailing `/` for each folder.
/// A Git checkout lists its tracked and unignored files; other folders are walked.
pub(super) fn list(root: &Path) -> Vec<String> {
    let mut files = git_files(root).unwrap_or_else(|| walk(root));
    files.truncate(MAX_LISTED);
    let mut folders: Vec<String> = files
        .iter()
        .flat_map(|file| {
            file.match_indices('/')
                .map(|(end, _)| file[..=end].to_owned())
        })
        .collect();
    folders.sort();
    folders.dedup();
    files.extend(folders);
    files
}

fn git_files(root: &Path) -> Option<Vec<String>> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let mut files: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter(|file| !file.is_empty())
        .map(str::to_owned)
        .collect();
    files.sort();
    files.dedup();
    Some(files)
}

fn walk(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut pending = vec![(root.to_path_buf(), 0)];
    while let Some((folder, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') || files.len() >= MAX_LISTED {
                continue;
            }
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            match entry.file_type() {
                Ok(kind) if kind.is_dir() && depth < 6 => pending.push((path.clone(), depth + 1)),
                Ok(kind) if kind.is_file() => files.push(relative.to_string_lossy().into_owned()),
                _ => {}
            }
        }
    }
    files.sort();
    files
}

/// Paths whose name starts with the query, then paths that start with it, then paths that
/// contain it; shorter paths first within each group.
pub(super) fn filter(paths: &[String], query: &str) -> Vec<Entry> {
    let query = query.to_lowercase();
    let mut ranked: Vec<(u8, &String)> = paths
        .iter()
        .filter_map(|path| {
            let lower = path.to_lowercase();
            let name = lower.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            let rank = if name.starts_with(&query) {
                0
            } else if lower.starts_with(&query) {
                1
            } else if lower.contains(&query) {
                2
            } else {
                return None;
            };
            Some((rank, path))
        })
        .collect();
    ranked.sort_by_key(|(rank, path)| (*rank, path.len()));
    ranked
        .into_iter()
        .take(MAX_SHOWN)
        .map(|(_, path)| Entry {
            name: path.clone(),
            description: String::new(),
            hint: String::new(),
            owner: if path.ends_with('/') {
                Owner::Folder
            } else {
                Owner::File
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mention_starts_with_an_at_sign_at_a_word_start() {
        assert_eq!(typed("look at @src/ma"), Some("src/ma"));
        assert_eq!(typed("@"), Some(""));
        assert_eq!(typed("mail me@example.com"), None);
        assert_eq!(typed("@src/main.rs and"), None);
        assert_eq!(typed(""), None);
    }

    #[test]
    fn names_rank_before_paths_that_only_contain_the_query() {
        let paths: Vec<String> = ["docs/main-notes.md", "src/main.rs", "src/", "lib/domain.rs"]
            .map(String::from)
            .into();
        let names: Vec<_> = filter(&paths, "MAIN")
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(
            names,
            ["src/main.rs", "docs/main-notes.md", "lib/domain.rs"]
        );
        assert_eq!(filter(&paths, "src")[0].owner, Owner::Folder);
    }

    #[test]
    fn a_folder_lists_its_files_and_their_folders() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("src/ui")).unwrap();
        std::fs::create_dir_all(root.path().join(".hidden")).unwrap();
        std::fs::write(root.path().join("src/ui/chat.rs"), "").unwrap();
        std::fs::write(root.path().join(".hidden/secret"), "").unwrap();
        std::fs::write(root.path().join("README.md"), "").unwrap();
        assert_eq!(
            list(root.path()),
            ["README.md", "src/ui/chat.rs", "src/", "src/ui/"]
        );
    }
}
