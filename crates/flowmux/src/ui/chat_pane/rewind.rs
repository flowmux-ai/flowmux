// SPDX-License-Identifier: GPL-3.0-or-later

//! Rewinding a chat to one of its turns: what the new chat keeps, and where the agent's copy
//! of the conversation ends.

use flowmux_state::chat_history::Record;

use super::runtime::Message;

pub(super) struct Plan {
    /// The records before the turn, which the new chat shows.
    pub records: Vec<Record>,
    /// Where the agent's copy ends: Claude's last message, or Codex's turn, before the turn.
    pub at: Option<String>,
    /// The turn's prompt, which goes back into the composer.
    pub prompt: Message,
    /// Claude's ID of the turn's first message, since which its file changes can be rewound.
    pub files_from: Option<String>,
}

/// Plans a rewind to the `turn`th turn, counting turns from zero. `None` when there is no such
/// turn.
pub(super) fn plan(records: Vec<Record>, turn: usize, prompt: &str) -> Option<Plan> {
    let (cut, next) = start(&records, turn, prompt)?;
    let files_from = records[cut..next.unwrap_or(records.len())]
        .iter()
        .find_map(|record| match record {
            Record::Finished { start, .. } => start.clone(),
            _ => None,
        });
    let Record::Begin { prompt, images, .. } = &records[cut] else {
        unreachable!("the cut is at a turn's start");
    };
    let prompt = Message {
        text: prompt.clone(),
        images: images.clone(),
    };
    // A turn without a checkpoint, such as a command or one stopped before any answer, added
    // nothing to go back to; the one before it holds the place.
    let at = records[..cut].iter().rev().find_map(|record| match record {
        Record::Finished { checkpoint, .. } => checkpoint.clone(),
        _ => None,
    });
    let mut records = records;
    records.truncate(cut);
    Some(Plan {
        records,
        at,
        prompt,
        files_from,
    })
}

/// Plans a fork through the `turn`th turn: the new chat keeps that turn and those before it,
/// and its composer starts empty.
pub(super) fn fork_plan(records: Vec<Record>, turn: usize, prompt: &str) -> Option<Plan> {
    let (cut, next) = start(&records, turn, prompt)?;
    let end = next.unwrap_or(records.len());
    let at = records[cut..end]
        .iter()
        .rev()
        .find_map(|record| match record {
            Record::Finished { checkpoint, .. } => checkpoint.clone(),
            _ => None,
        });
    let mut records = records;
    records.truncate(end);
    Some(Plan {
        records,
        at,
        prompt: Message::default(),
        files_from: None,
    })
}

/// Where the turn chosen begins in the history, and where the next one does. The chat can
/// show a turn its history lacks, such as a message the Agent Host refused, so the turn is
/// the saved one sent as `prompt` at or before that position.
fn start(records: &[Record], turn: usize, prompt: &str) -> Option<(usize, Option<usize>)> {
    let starts: Vec<usize> = records
        .iter()
        .enumerate()
        .filter(|(_, record)| matches!(record, Record::Begin { steer: false, .. }))
        .map(|(index, _)| index)
        .collect();
    let position = starts[..starts.len().min(turn + 1)].iter().rposition(
        |index| matches!(&records[*index], Record::Begin { prompt: sent, .. } if sent == prompt),
    )?;
    Some((starts[position], starts.get(position + 1).copied()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn begin(prompt: &str, steer: bool) -> Record {
        Record::Begin {
            prompt: prompt.into(),
            images: Vec::new(),
            steer,
            at: None,
            own: false,
        }
    }

    fn finished(status: &str, checkpoint: Option<&str>) -> Record {
        Record::Finished {
            verifications: Vec::new(),
            status: status.into(),
            detail: None,
            elapsed: 1,
            checkpoint: checkpoint.map(Into::into),
            start: checkpoint.map(|checkpoint| format!("{checkpoint}-start")),
            spent: None,
        }
    }

    fn records_for_fork() -> Vec<Record> {
        vec![
            begin("First", false),
            finished("Completed", Some("m1")),
            begin("Second", false),
            begin("Also this", true),
            finished("Completed", Some("m2")),
            begin("Third", false),
            finished("Completed", Some("m3")),
        ]
    }

    #[test]
    fn a_rewind_keeps_the_turns_before_and_returns_the_prompt() {
        let records = vec![
            begin("First", false),
            finished("Completed", Some("m1")),
            begin("Second", false),
            begin("Also this", true),
            finished("Completed", Some("m2")),
            begin("Refused", false),
            finished("Not sent", None),
            begin("Third", false),
            finished("Interrupted", None),
        ];
        let plan = plan(records.clone(), 1, "Second").unwrap();
        assert_eq!(plan.records.len(), 2);
        assert_eq!(plan.prompt.text, "Second");
        assert_eq!(plan.at.as_deref(), Some("m1"));
        // Files are rewound from the cut turn's first message.
        assert_eq!(plan.files_from.as_deref(), Some("m2-start"));

        let first = super::plan(records.clone(), 0, "First").unwrap();
        assert!(first.records.is_empty() && first.at.is_none());
        assert!(super::plan(records.clone(), 4, "Fifth").is_none());
        // A refused message the history lacks shifts the chat's later turns by one.
        let shifted = super::plan(records, 3, "Refused").unwrap();
        assert_eq!(shifted.prompt.text, "Refused");
        assert_eq!(shifted.records.len(), 5);
        assert!(shifted.files_from.is_none());
        // A turn that saved no checkpoint leaves the place of the one before it.
        assert_eq!(shifted.at.as_deref(), Some("m2"));

        let fork = fork_plan(records_for_fork(), 1, "Second").unwrap();
        // Through the second turn, ending where it did.
        assert_eq!(fork.records.len(), 5);
        assert_eq!(fork.at.as_deref(), Some("m2"));
        assert!(fork.prompt.text.is_empty());
    }
}
