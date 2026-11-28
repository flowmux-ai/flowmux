// SPDX-License-Identifier: GPL-3.0-or-later

//! Unsent chat drafts, kept under the state directory so they survive a restart.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use flowmux_core::SurfaceId;

use super::runtime::Message;

// ponytail: a closed chat's draft file stays; prune with its history if they pile up.
fn path(chat: SurfaceId) -> Option<PathBuf> {
    Some(
        flowmux_config::paths::state_dir()?
            .join("chat-drafts")
            .join(format!("{chat}.json")),
    )
}

pub(super) fn load(chat: SurfaceId) -> Option<Message> {
    read(&path(chat)?)
}

/// Saves `draft`, or removes the saved one when it is empty.
pub(super) fn save(chat: SurfaceId, draft: &Message) {
    let Some(path) = path(chat) else { return };
    if let Err(error) = write(&path, draft) {
        tracing::warn!(%error, "unable to save the chat draft");
    }
}

fn read(path: &Path) -> Option<Message> {
    let draft: Message = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    // An image whose file is gone cannot be sent.
    let images = draft
        .images
        .iter()
        .filter(|id| super::runtime::pasted_image_path(id).is_some_and(|path| path.is_file()))
        .cloned()
        .collect();
    Some(Message { images, ..draft })
}

fn write(path: &Path, draft: &Message) -> std::io::Result<()> {
    if draft.text.is_empty() && draft.images.is_empty() {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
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
        .write_all(&serde_json::to_vec(draft)?)?;
    std::fs::rename(temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_is_kept_until_it_is_emptied() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("chat-drafts").join("chat.json");
        let draft = Message {
            text: "Half a thought".into(),
            ..Message::default()
        };
        write(&path, &draft).unwrap();
        assert_eq!(read(&path).unwrap().text, "Half a thought");
        write(&path, &Message::default()).unwrap();
        assert!(!path.exists() && read(&path).is_none());
        // Removing a draft that was never saved is not an error.
        write(&path, &Message::default()).unwrap();
    }
}
