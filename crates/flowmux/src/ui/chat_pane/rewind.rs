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
}

/// Plans a rewind to the `turn`th turn, counting turns from zero. `None` when there is no such
/// turn.
pub(super) fn plan(records: Vec<Record>, turn: usize) -> Option<Plan> {
    let mut begun = 0;
    let mut cut = None;
    for (index, record) in records.iter().enumerate() {
        if let Record::Begin { steer: false, .. } = record {
            if begun == turn {
                cut = Some(index);
                break;
            }
            begun += 1;
        }
    }
    let cut = cut?;
    let Record::Begin { prompt, images, .. } = &records[cut] else {
        unreachable!("the cut is at a turn's start");
    };
    let prompt = Message {
        text: prompt.clone(),
        images: images.clone(),
    };
    let at = records[..cut].iter().rev().find_map(|record| match record {
        Record::Finished { checkpoint, .. } => Some(checkpoint.clone()),
        _ => None,
    });
    let mut records = records;
    records.truncate(cut);
    Some(Plan {
        records,
        at: at.flatten(),
        prompt,
    })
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
        }
    }

    fn finished(status: &str, checkpoint: Option<&str>) -> Record {
        Record::Finished {
            status: status.into(),
            detail: None,
            elapsed: 1,
            checkpoint: checkpoint.map(Into::into),
        }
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
        let plan = plan(records.clone(), 1).unwrap();
        assert_eq!(plan.records.len(), 2);
        assert_eq!(plan.prompt.text, "Second");
        assert_eq!(plan.at.as_deref(), Some("m1"));

        let first = super::plan(records.clone(), 0).unwrap();
        assert!(first.records.is_empty() && first.at.is_none());
        assert!(super::plan(records, 4).is_none());
    }
}
