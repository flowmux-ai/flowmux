// SPDX-License-Identifier: GPL-3.0-or-later

//! GitHub pull requests and issues a chat links to or opens, described by the user's own
//! `gh` for a link's tooltip and for the pull requests a turn opened.

use std::cell::RefCell;
use std::collections::HashMap;

use gtk::glib;

/// A pull request or issue a link names.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Reference {
    pub owner: String,
    pub repo: String,
    pub pull: bool,
    pub number: u64,
}

impl Reference {
    pub fn parse(url: &str) -> Option<Self> {
        let rest = url
            .strip_prefix("https://github.com/")
            .or_else(|| url.strip_prefix("http://github.com/"))?;
        let mut parts = rest.split(['/', '#', '?']);
        let (owner, repo, kind) = (parts.next()?, parts.next()?, parts.next()?);
        let number = parts.next()?.parse().ok()?;
        // `.` and `..` would make the API path step out of the repository.
        let name = |part: &str| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        };
        let pull = match kind {
            "pull" => true,
            "issues" => false,
            _ => return None,
        };
        (name(owner) && name(repo)).then(|| Self {
            owner: owner.into(),
            repo: repo.into(),
            pull,
            number,
        })
    }

    pub fn url(&self) -> String {
        let kind = if self.pull { "pull" } else { "issues" };
        format!(
            "https://github.com/{}/{}/{kind}/{}",
            self.owner, self.repo, self.number
        )
    }

    pub fn short(&self) -> String {
        format!("{}/{}#{}", self.owner, self.repo, self.number)
    }
}

/// The pull requests a command's row says it opened, such as with `gh pr create`.
pub(super) fn opened_pull_requests(detail: &str) -> Vec<Reference> {
    if !detail.contains("pr create") {
        return Vec::new();
    }
    let mut found = Vec::new();
    for word in detail.split(|c: char| c.is_whitespace() || "\"'<>()[]".contains(c)) {
        if let Some(reference) = Reference::parse(word).filter(|reference| reference.pull) {
            if !found.contains(&reference) {
                found.push(reference);
            }
        }
    }
    found
}

enum Known {
    /// Asked; each caller waiting for the answer.
    Pending(Vec<Box<dyn FnOnce(String)>>),
    Ready(String),
    Unavailable,
}

thread_local! {
    // ponytail: kept for the process; a pull request merged meanwhile shows its older state.
    static KNOWN: RefCell<HashMap<Reference, Known>> = RefCell::default();
}

/// The reference's description once `gh` has given it. Until then this asks `gh` once and
/// calls `ready` when the description arrives; without `gh`, or signed out, it never does.
pub(super) fn describe(
    reference: &Reference,
    ready: impl FnOnce(String) + 'static,
) -> Option<String> {
    let asked = KNOWN.with(|known| {
        let mut known = known.borrow_mut();
        match known.get_mut(reference) {
            Some(Known::Ready(text)) => Err(Some(text.clone())),
            // A reference shown twice while `gh` answers is described in both places.
            Some(Known::Pending(waiting)) => {
                waiting.push(Box::new(ready));
                Err(None)
            }
            Some(Known::Unavailable) => Err(None),
            None => {
                known.insert(reference.clone(), Known::Pending(vec![Box::new(ready)]));
                Ok(())
            }
        }
    });
    if let Err(known) = asked {
        return known;
    }
    let reference = reference.clone();
    glib::spawn_future_local(async move {
        let asking = reference.clone();
        let fetched = gtk::gio::spawn_blocking(move || fetch(&asking))
            .await
            .ok()
            .flatten();
        let waiting = KNOWN.with(|known| {
            known.borrow_mut().insert(
                reference,
                fetched.clone().map_or(Known::Unavailable, Known::Ready),
            )
        });
        if let (Some(text), Some(Known::Pending(waiting))) = (fetched, waiting) {
            for ready in waiting {
                ready(text.clone());
            }
        }
    });
    None
}

fn fetch(reference: &Reference) -> Option<String> {
    let endpoint = format!(
        "repos/{}/{}/{}/{}",
        reference.owner,
        reference.repo,
        if reference.pull { "pulls" } else { "issues" },
        reference.number
    );
    let mut command = std::process::Command::new("gh");
    // A Flowmux started from the Dock lacks the login shell's PATH that finds `gh`.
    if let Some(path) = crate::ui::chat_runtime::chat_path() {
        command.env("PATH", path);
    }
    let mut child = command
        .args(["api", &endpoint])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    // Read while it runs: a reply larger than the pipe would otherwise stall it.
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut stdout = Vec::new();
        let _ = std::io::Read::read_to_end(&mut out, &mut stdout);
        stdout
    });
    // A slow network or a sign-in prompt does not hold a worker thread for long.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let stdout = reader.join().ok()?;
    status.success().then_some(())?;
    Some(summary(reference, &serde_json::from_slice(&stdout).ok()?))
}

/// One line saying what the pull request or issue is, its state and who opened it.
fn summary(reference: &Reference, value: &serde_json::Value) -> String {
    let state = value["state"].as_str().unwrap_or("");
    let state = if value["merged_at"].is_string() || value["merged"] == true {
        "Merged"
    } else if state == "open" && value["draft"] == true {
        "Draft"
    } else if state == "open" {
        "Open"
    } else if state == "closed" {
        "Closed"
    } else {
        state
    };
    let kind = if reference.pull {
        "Pull request"
    } else {
        "Issue"
    };
    let title: String = value["title"]
        .as_str()
        .unwrap_or("")
        .chars()
        .take(200)
        .collect();
    let mut line = format!("{kind} {} · {state} · {title}", reference.short());
    if let Some(author) = value["user"]["login"].as_str() {
        line.push_str(&format!(" · by {author}"));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_name_pull_requests_and_issues() {
        let pull = Reference::parse("https://github.com/o/r.rs/pull/12#discussion_r1").unwrap();
        assert_eq!((pull.short(), pull.pull), ("o/r.rs#12".into(), true));
        assert_eq!(pull.url(), "https://github.com/o/r.rs/pull/12");
        assert!(
            !Reference::parse("https://github.com/o/r/issues/3")
                .unwrap()
                .pull
        );
        assert_eq!(Reference::parse("https://github.com/o/r/blob/main/x"), None);
        assert_eq!(Reference::parse("https://github.com/o/r/pull/x"), None);
        assert_eq!(Reference::parse("https://example.com/o/r/pull/1"), None);
        assert_eq!(Reference::parse("https://github.com/a/../issues/1"), None);
        assert_eq!(Reference::parse("https://github.com/./r/pull/1"), None);
    }

    #[test]
    fn a_pr_create_command_names_the_pull_request_it_opened() {
        let detail = "{\"command\":\"gh pr create --fill\"}\nhttps://github.com/o/r/pull/7\n";
        assert_eq!(opened_pull_requests(detail)[0].number, 7);
        // A link merely read in output is not one the turn opened.
        assert!(opened_pull_requests("cat notes\nhttps://github.com/o/r/pull/7").is_empty());
    }

    #[test]
    fn a_summary_says_the_state_and_the_title() {
        let pull = Reference::parse("https://github.com/o/r/pull/7").unwrap();
        let value = serde_json::json!({"state":"closed","merged_at":"2026-01-01","title":"Fix it",
            "user":{"login":"dev"}});
        assert_eq!(
            summary(&pull, &value),
            "Pull request o/r#7 · Merged · Fix it · by dev"
        );
        let value = serde_json::json!({"state":"open","draft":true,"title":"WIP"});
        assert_eq!(summary(&pull, &value), "Pull request o/r#7 · Draft · WIP");
    }
}
