// SPDX-License-Identifier: GPL-3.0-or-later
//! Terminal modes set by output that no longer fits in a replay tail. A
//! replay restores these before the kept bytes, so a full-screen program
//! stays on its own screen and keeps its key and mouse encoding, scroll
//! region, autowrap and line-drawing character sets. SGR is not tracked: a
//! TUI sets it again before its next run of text.
use alacritty_terminal::vte::{Params, Parser, Perform};
use std::collections::BTreeMap;

// DEC private modes whose loss changes input or the visible buffer.
const TRACKED: [u16; 15] = [
    1, 6, 7, 25, 47, 1000, 1002, 1003, 1004, 1005, 1006, 1015, 1047, 1049, 2004,
];
// The kept bytes resume at the first line or escape after a cut.
const RESYNC_WINDOW: usize = 4096;

#[derive(Default)]
pub struct Modes {
    parser: Parser,
    state: State,
}
#[derive(Default)]
struct State {
    private: BTreeMap<u16, bool>,
    keypad: bool,
    // DECSTBM as sent; `None` is the whole screen.
    region: Option<(u16, u16)>,
    // G0 and G1 designators other than ASCII, and whether SO selected G1.
    charsets: [Option<u8>; 2],
    shifted: bool,
}
impl Perform for State {
    fn execute(&mut self, byte: u8) {
        match byte {
            0x0e => self.shifted = true,
            0x0f => self.shifted = false,
            _ => {}
        }
    }
    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _: bool, action: char) {
        if intermediates.is_empty() && action == 'r' {
            let mut p = params.iter().map(|p| p.first().copied().unwrap_or(0));
            let top = p.next().unwrap_or(0);
            let bottom = p.next().unwrap_or(0);
            self.region = (top > 1 || bottom > 0).then_some((top.max(1), bottom));
            return;
        }
        if intermediates != b"?" || !matches!(action, 'h' | 'l') {
            return;
        }
        for mode in params.iter().filter_map(|p| p.first()) {
            if TRACKED.contains(mode) {
                self.private.insert(*mode, action == 'h');
            }
        }
    }
    fn esc_dispatch(&mut self, intermediates: &[u8], _: bool, byte: u8) {
        if let [set @ (b'(' | b')')] = intermediates {
            self.charsets[usize::from(*set == b')')] = (byte != b'B').then_some(byte);
            return;
        }
        if !intermediates.is_empty() {
            return;
        }
        match byte {
            b'=' => self.keypad = true,
            b'>' => self.keypad = false,
            b'c' => *self = Self::default(),
            _ => {}
        }
    }
}
impl Modes {
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.state, bytes);
    }
    /// Sequences that recreate every tracked mode that differs from a reset terminal.
    pub fn prefix(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (mode, on) in &self.state.private {
            if *on != matches!(mode, 7 | 25) {
                out.extend_from_slice(
                    format!("\x1b[?{mode}{}", if *on { 'h' } else { 'l' }).as_bytes(),
                );
            }
        }
        if self.state.keypad {
            out.extend_from_slice(b"\x1b=");
        }
        // DECSTBM homes the cursor, so it follows DECOM.
        if let Some((top, bottom)) = self.state.region {
            let bottom = if bottom > 0 {
                bottom.to_string()
            } else {
                String::new()
            };
            out.extend_from_slice(format!("\x1b[{top};{bottom}r").as_bytes());
        }
        for (set, designator) in b"()".iter().copied().zip(self.state.charsets) {
            if let Some(d) = designator {
                out.extend_from_slice(&[0x1b, set, d]);
            }
        }
        if self.state.shifted {
            out.push(0x0e);
        }
        out
    }
}

/// Drop a partial line, escape sequence or UTF-8 character left by a cut.
pub fn resync(bytes: &[u8]) -> &[u8] {
    let window = &bytes[..bytes.len().min(RESYNC_WINDOW)];
    match window.iter().position(|b| matches!(b, b'\n' | 0x1b)) {
        Some(i) if bytes[i] == b'\n' => &bytes[i + 1..],
        Some(i) => &bytes[i..],
        None => {
            let start = bytes
                .iter()
                .position(|b| b & 0xc0 != 0x80)
                .unwrap_or(bytes.len());
            &bytes[start..]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restores_only_modes_that_differ_from_a_reset_terminal() {
        let mut m = Modes::default();
        m.feed(b"\x1b[?1049h\x1b[?1;2004h\x1b[?1000h\x1b=\x1b[?25l\x1b[?7h\x1b[?100");
        m.feed(b"0l\x1b[?25h");
        assert_eq!(m.prefix(), b"\x1b[?1h\x1b[?1049h\x1b[?2004h\x1b=");
        m.feed(b"\x1b[?1049l\x1b>");
        assert_eq!(m.prefix(), b"\x1b[?1h\x1b[?2004h");
        m.feed(b"\x1b[?6;7l\x1b[2;23r\x1b(0\x1b)0\x0e");
        assert_eq!(
            m.prefix(),
            b"\x1b[?1h\x1b[?7l\x1b[?2004h\x1b[2;23r\x1b(0\x1b)0\x0e"
        );
        m.feed(b"\x1b[?6h\x1b[r\x1b(B\x0f\x1b[5r");
        assert_eq!(
            m.prefix(),
            b"\x1b[?1h\x1b[?6h\x1b[?7l\x1b[?2004h\x1b[5;r\x1b)0"
        );
        m.feed(b"\x1bc");
        assert!(m.prefix().is_empty());
    }
    #[test]
    fn a_cut_resumes_at_a_line_an_escape_or_a_character_boundary() {
        assert_eq!(resync(b"2;31mred\r\nnext"), b"next");
        assert_eq!(resync(b"0;1H\x1b[2Jtext"), b"\x1b[2Jtext");
        assert_eq!(
            resync("\u{d55c}\u{ae00}".as_bytes().split_at(1).1),
            "\u{ae00}".as_bytes()
        );
    }
}
