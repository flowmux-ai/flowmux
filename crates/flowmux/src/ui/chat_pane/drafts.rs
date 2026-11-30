// SPDX-License-Identifier: GPL-3.0-or-later

//! Unsent chat drafts and queued messages, kept under the state directory so they survive a
//! restart.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use flowmux_core::SurfaceId;

use serde::{Deserialize, Serialize};

use super::pastes::Content;
use super::runtime::{Message, Settings};

/// What the composer holds and the messages queued behind a running turn.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Draft {
    /// The composer's own text; each paste sits at its character offset in it.
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pastes: Vec<(i32, Content)>,
    /// A draft saved before pastes kept their place held its pasted text in `text` and its
    /// images here; they go at the end.
    #[serde(default, skip_serializing)]
    pub images: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<Queued>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Queued {
    #[serde(flatten)]
    pub message: Message,
    pub settings: Settings,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub external: bool,
}

impl Draft {
    fn is_empty(&self) -> bool {
        self.text.is_empty() && self.pastes.is_empty() && self.queue.is_empty()
    }
}

// ponytail: a closed chat's draft file stays; prune with its history if they pile up.
fn path(chat: SurfaceId) -> Option<PathBuf> {
    Some(
        flowmux_config::paths::state_dir()?
            .join("chat-drafts")
            .join(format!("{chat}.json")),
    )
}

pub(super) fn load(chat: SurfaceId) -> Option<Draft> {
    read(&path(chat)?)
}

/// Saves `draft`, or removes the saved one when it is empty.
pub(super) fn save(chat: SurfaceId, draft: &Draft) {
    let Some(path) = path(chat) else { return };
    if let Err(error) = write(&path, draft) {
        tracing::warn!(%error, "unable to save the chat draft");
    }
}

fn read(path: &Path) -> Option<Draft> {
    let mut draft: Draft = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let end = draft.text.chars().count() as i32;
    let images = std::mem::take(&mut draft.images);
    draft
        .pastes
        .extend(images.into_iter().map(|id| (end, Content::Image(id))));
    // An image whose file is gone cannot be sent.
    let kept =
        |id: &String| super::runtime::pasted_image_path(id).is_some_and(|path| path.is_file());
    draft.pastes.retain(|(_, content)| match content {
        Content::Image(id) => kept(id),
        Content::Text(_) => true,
    });
    for queued in &mut draft.queue {
        queued.message.images.retain(kept);
    }
    // A queued image alone, whose file is gone, leaves nothing to send.
    draft.queue.retain(|queued| {
        !queued.message.text.trim().is_empty() || !queued.message.images.is_empty()
    });
    Some(draft)
}

fn write(path: &Path, draft: &Draft) -> std::io::Result<()> {
    if draft.is_empty() {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
    write_private(path, &serde_json::to_vec(draft)?)
}

/// Replaces `path` with `bytes`, readable only by this user.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent().unwrap())?;
    let temporary = path.with_extension("tmp");
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)?
        .write_all(bytes)?;
    std::fs::rename(temporary, path)
}

/// What a forked or rewound chat copies, kept until the copy has a session of its own so that
/// a start that fails, even before a restart, copies it again.
#[derive(Serialize, Deserialize)]
struct Fork {
    from: Option<String>,
    at: Option<String>,
}

fn fork_path(chat: SurfaceId) -> Option<PathBuf> {
    Some(
        flowmux_config::paths::state_dir()?
            .join("chat-forks")
            .join(format!("{chat}.json")),
    )
}

pub(super) fn save_fork(chat: SurfaceId, fork: &super::runtime::Fork) {
    let Some(path) = fork_path(chat) else { return };
    let saved = Fork {
        from: fork.from.clone(),
        at: fork.at.clone(),
    };
    if let Err(error) = write_private(&path, &serde_json::to_vec(&saved).unwrap_or_default()) {
        tracing::warn!(%error, "unable to save the chat's fork");
    }
}

pub(super) fn load_fork(chat: SurfaceId) -> Option<super::runtime::Fork> {
    let saved: Fork = serde_json::from_slice(&std::fs::read(fork_path(chat)?).ok()?).ok()?;
    Some(super::runtime::Fork {
        from: saved.from,
        at: saved.at,
    })
}

pub(super) fn forget_fork(chat: SurfaceId) {
    if let Some(path) = fork_path(chat) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_is_kept_until_it_is_emptied() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("chat-drafts").join("chat.json");
        let draft = Draft {
            text: "Half a thought".into(),
            ..Draft::default()
        };
        write(&path, &draft).unwrap();
        assert_eq!(read(&path).unwrap().text, "Half a thought");
        write(&path, &Draft::default()).unwrap();
        assert!(!path.exists() && read(&path).is_none());
        // Removing a draft that was never saved is not an error.
        write(&path, &Draft::default()).unwrap();
    }

    #[test]
    fn pasted_text_and_the_queue_are_kept_with_the_draft() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("chat-drafts").join("chat.json");
        let draft = Draft {
            text: "See  here".into(),
            pastes: vec![(4, Content::Text("line one\nline two".into()))],
            queue: vec![Queued {
                message: Message {
                    text: "Then this".into(),
                    images: Vec::new(),
                },
                settings: Settings {
                    model: Some("m".into()),
                    ..Settings::default()
                },
                external: false,
            }],
            ..Draft::default()
        };
        write(&path, &draft).unwrap();
        let read = read(&path).unwrap();
        assert_eq!(read.text, "See  here");
        assert!(
            matches!(&read.pastes[..], [(4, Content::Text(text))] if text == "line one\nline two")
        );
        assert_eq!(read.queue[0].message.text, "Then this");
        assert_eq!(read.queue[0].settings.model.as_deref(), Some("m"));
        // A queue alone is kept too.
        write(
            &path,
            &Draft {
                queue: draft.queue,
                ..Draft::default()
            },
        )
        .unwrap();
        assert!(path.exists());
    }

    #[test]
    fn an_older_draft_still_loads() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("chat.json");
        std::fs::write(&path, r#"{"text":"Old draft","images":["gone"]}"#).unwrap();
        let read = read(&path).unwrap();
        assert_eq!(read.text, "Old draft");
        // The image file is gone, so it is left out.
        assert!(read.pastes.is_empty());
    }
}
