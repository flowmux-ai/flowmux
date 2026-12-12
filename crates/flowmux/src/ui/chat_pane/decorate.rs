// SPDX-License-Identifier: GPL-3.0-or-later

//! Marks what a draft refers to as it is typed: its leading `/command`, its `@` mentions and
//! its inline code, so each reads apart from the message around it.

use gtk::gdk;
use gtk::prelude::*;

use super::commands;

const REFERENCE: &str = "flowmux-chat-draft-reference";
const CODE: &str = "flowmux-chat-draft-code";
/// ponytail: a longer draft, such as one holding a large paste, is left unmarked rather than
/// scanned on every keystroke; mark only the edited lines if that is ever missed.
const LONGEST: i32 = 20_000;

/// The character ranges of `draft` to mark, each with whether it is code.
fn ranges(draft: &str) -> Vec<(usize, usize, bool)> {
    if !draft.starts_with('/') && !draft.contains(['@', '`']) {
        return Vec::new();
    }
    let chars: Vec<char> = draft.chars().collect();
    let mut found = Vec::new();
    // Code first: a mention or command inside it is only text.
    let mut open = None;
    for (at, c) in chars.iter().enumerate() {
        match (*c, open) {
            ('\n', _) => open = None,
            ('`', None) => open = Some(at),
            ('`', Some(start)) => {
                // A fence's backticks hold nothing between them.
                if at > start + 1 {
                    found.push((start, at + 1, true));
                }
                open = None;
            }
            _ => {}
        }
    }
    let in_code = |at: usize| {
        found
            .iter()
            .any(|(start, end, _)| (*start..*end).contains(&at))
    };
    let mut references = Vec::new();
    if let Some((name, _)) = commands::parse(draft) {
        references.push((0, 1 + name.chars().count(), false));
    }
    let mut at = 0;
    while at < chars.len() {
        let starts_word = at == 0 || chars[at - 1].is_whitespace();
        if chars[at] == '@' && starts_word && !in_code(at) {
            let end = chars[at..]
                .iter()
                .position(|c| c.is_whitespace())
                .map_or(chars.len(), |length| at + length);
            // As `mentions::typed`: a bare `@` or one holding another names nothing.
            if end > at + 1 && !chars[at + 1..end].contains(&'@') {
                references.push((at, end, false));
            }
            at = end;
        } else {
            at += 1;
        }
    }
    found.extend(references);
    found
}

/// Marks `buffer`'s draft again after it changed.
pub(super) fn apply(buffer: &gtk::TextBuffer) {
    let tags = buffer.tag_table();
    let tag = |name: &str, code: bool| {
        tags.lookup(name).unwrap_or_else(|| {
            // Translucent grey reads on light and dark themes, as a paste's preview does.
            let tag = gtk::TextTag::builder()
                .name(name)
                .background_rgba(&gdk::RGBA::new(0.5, 0.5, 0.5, 0.2))
                .build();
            if code {
                tag.set_family(Some("monospace"));
            } else {
                tag.set_weight(600);
            }
            tags.add(&tag);
            tag
        })
    };
    let (reference, code) = (tag(REFERENCE, false), tag(CODE, true));
    let (start, end) = buffer.bounds();
    buffer.remove_tag(&reference, &start, &end);
    buffer.remove_tag(&code, &start, &end);
    if buffer.char_count() > LONGEST {
        return;
    }
    // A slice keeps one character for anything embedded, so offsets stay the buffer's.
    for (from, to, is_code) in ranges(&buffer.slice(&start, &end, true)) {
        buffer.apply_tag(
            if is_code { &code } else { &reference },
            &buffer.iter_at_offset(from as i32),
            &buffer.iter_at_offset(to as i32),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::ranges;

    #[test]
    fn a_leading_command_is_marked_and_a_path_is_not() {
        assert_eq!(ranges("/compact keep the plan"), [(0, 8, false)]);
        assert_eq!(ranges("/tmp/app.log is empty"), []);
        assert_eq!(ranges("see /compact"), []);
    }

    #[test]
    fn mentions_are_marked_where_a_word_starts() {
        assert_eq!(ranges("read @src/main.rs now"), [(5, 17, false)]);
        assert_eq!(ranges("mail me@example.com or @ alone"), []);
        assert_eq!(ranges("@a\n@b"), [(0, 2, false), (3, 5, false)]);
    }

    #[test]
    fn code_is_marked_on_one_line_and_hides_what_it_holds() {
        assert_eq!(ranges("run `ls @x` here"), [(4, 11, true)]);
        assert_eq!(ranges("an open ` tick\nand another ` line"), []);
        assert_eq!(ranges("```\ncode\n```"), []);
    }

    #[test]
    fn offsets_count_characters() {
        assert_eq!(ranges("한글 @파일 `코드`"), [(7, 11, true), (3, 6, false)]);
    }
}
