// SPDX-License-Identifier: GPL-3.0-or-later
//! GTK-specific display width and minimap projection for shared scrollback.

pub(crate) use flowmux_core::scrollback::{
    normalize_plain_text_snapshot, replay_bytes, snapshot_from_vte_html,
};
use gtk::glib::Unichar;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VtePixelRun {
    pub(crate) column: usize,
    pub(crate) len: usize,
    pub(crate) color: Option<[u8; 3]>,
}

/// Convert VTE's styled text into the occupied cell runs used by the minimap.
/// Explicit backgrounds win over glyph colors, matching the terminal cell view.
pub(crate) fn vte_html_pixel_rows(
    html: &str,
    columns: usize,
) -> Result<Vec<Vec<VtePixelRun>>, String> {
    let columns = columns.max(1);
    let mut rows: Vec<Vec<VtePixelRun>> = vec![Vec::new()];
    let mut column: usize = 0;
    flowmux_core::scrollback::visit_vte_colors(html, |foreground, background, text| {
        for ch in text.chars() {
            if ch == '\n' {
                rows.push(Vec::new());
                column = 0;
            } else {
                let width = terminal_cell_width(ch);
                if width == 0 {
                    continue;
                }
                if column.saturating_add(width) > columns {
                    rows.push(Vec::new());
                    column = 0;
                }
                let color =
                    background.or_else(|| (!ch.is_whitespace()).then_some(foreground).flatten());
                if color.is_some() || !ch.is_whitespace() {
                    let row = rows.last_mut().expect("rows always contains one entry");
                    if row.last().is_some_and(|previous| {
                        previous.column + previous.len == column && previous.color == color
                    }) {
                        row.last_mut().unwrap().len += width;
                    } else {
                        row.push(VtePixelRun {
                            column,
                            len: width,
                            color,
                        });
                    }
                }
                column += width;
            }
        }
    })?;
    Ok(rows)
}

pub(crate) fn terminal_cell_width(ch: char) -> usize {
    // Printable ASCII needs no Unicode width lookup across the GLib FFI.
    if (' '..='~').contains(&ch) {
        1
    } else if ch.is_zero_width() {
        0
    } else if ch.is_wide() {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowmux_core::{
        TerminalScrollback, TerminalScrollbackFormat, TERMINAL_SCROLLBACK_MAX_BYTES,
    };

    #[test]
    fn cell_width_matches_glib_for_ascii_and_unicode() {
        for ch in (0..=127)
            .filter_map(char::from_u32)
            .chain("한글界é\u{301}\u{200b}\u{200d}🙂\u{fe0f}".chars())
        {
            let expected = if ch.is_zero_width() {
                0
            } else if ch.is_wide() {
                2
            } else {
                1
            };
            assert_eq!(terminal_cell_width(ch), expected, "{ch:?}");
        }
    }

    #[test]
    fn plain_snapshot_drops_viewport_padding_and_an_idle_prompt() {
        assert_eq!(normalize_plain_text_snapshot("\n\n\n➜  work \n"), "");
        assert_eq!(normalize_plain_text_snapshot("➜  work \n\n\n"), "");
        assert_eq!(
            normalize_plain_text_snapshot("\n\ncommand output\n\n➜  work \n\n"),
            "command output\n\n➜  work "
        );
    }

    #[test]
    fn styled_snapshot_trims_viewport_padding_without_losing_markup() {
        let snapshot = snapshot_from_vte_html(
            "<pre>\n<b><font color=\"#112233\">colored &amp; bold</font></b>\nplain\n\n</pre>",
            false,
        )
        .unwrap();
        assert_eq!(snapshot.format(), TerminalScrollbackFormat::VteHtml);
        assert_eq!(
            snapshot.content(),
            "<pre><b><font color=\"#112233\">colored &amp; bold</font></b>\nplain</pre>"
        );
    }

    #[test]
    fn minimap_pixels_keep_cell_position_and_terminal_color() {
        let rows = vte_html_pixel_rows(
            "<pre>  plain <font color=\"#112233\">color</font>   \n<span style=\"background-color:#445566\">  bg</span>한</pre>",
            80,
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0],
            vec![
                VtePixelRun {
                    column: 2,
                    len: 5,
                    color: None,
                },
                VtePixelRun {
                    column: 8,
                    len: 5,
                    color: Some([0x11, 0x22, 0x33]),
                },
            ]
        );
        assert_eq!(
            rows[1],
            vec![
                VtePixelRun {
                    column: 0,
                    len: 4,
                    color: Some([0x44, 0x55, 0x66]),
                },
                VtePixelRun {
                    column: 4,
                    len: 2,
                    color: None,
                },
            ]
        );
    }

    #[test]
    fn oversized_styled_snapshot_is_bounded_before_parsing() {
        let old_line = format!("<b>{}</b>", "old".repeat(1024));
        let html = format!(
            "<pre>{}\nrecent\nprompt</pre>",
            std::iter::repeat_n(old_line, 512)
                .collect::<Vec<_>>()
                .join("\n")
        );
        let snapshot = snapshot_from_vte_html(&html, false).unwrap();
        assert!(snapshot.content().len() <= TERMINAL_SCROLLBACK_MAX_BYTES);
        assert!(snapshot.content().ends_with("recent\nprompt</pre>"));
    }

    #[test]
    fn oversized_single_html_line_uses_plain_text_fallback() {
        let html = format!("<pre>{}</pre>", "x".repeat(TERMINAL_SCROLLBACK_MAX_BYTES));
        assert!(snapshot_from_vte_html(&html, false).is_err());
    }

    #[test]
    fn styled_replay_restores_foreground_background_and_bold() {
        let snapshot = TerminalScrollback::vte_html(
            "<pre><span style=\"background-color:#445566\"><font color=\"#112233\"><b>color</b></font></span>\nplain</pre>",
        );
        let replay = replay_bytes(&snapshot).unwrap().unwrap();
        assert_eq!(
            replay,
            b"\x1b[0m\x1b[1;38;2;17;34;51;48;2;68;85;102mcolor\x1b[0m\r\nplain\r\n"
        );
    }

    #[test]
    fn styled_replay_maps_extended_vte_attributes_and_entities() {
        let snapshot = TerminalScrollback::vte_html(
            "<pre><blink><strike><span style=\"text-decoration-line:overline\"><u style=\"text-decoration-style:wavy;text-decoration-color:#010203\"><i>A&lt;&amp;&#x1F642;</i></u></span></strike></blink>\nplain</pre>",
        );
        let replay = String::from_utf8(replay_bytes(&snapshot).unwrap().unwrap()).unwrap();
        assert!(replay.contains("\x1b[3;4:3;5;9;53;58;2;1;2;3mA<&🙂"));
        assert!(replay.ends_with("\x1b[0m\r\nplain\r\n"));
    }

    #[test]
    fn legacy_plain_text_replay_keeps_existing_prompt_filter() {
        assert!(replay_bytes(&TerminalScrollback::from("\n\nprompt\n"))
            .unwrap()
            .is_none());
        assert_eq!(
            replay_bytes(&TerminalScrollback::from("output\nprompt"))
                .unwrap()
                .unwrap(),
            b"output\r\nprompt\r\n"
        );
    }

    #[test]
    fn malformed_styled_snapshot_is_rejected() {
        assert!(snapshot_from_vte_html("<pre><b>broken</pre>", false).is_err());
    }

    #[gtk::test]
    async fn vte_styled_export_can_be_replayed_with_display_attributes() {
        use std::time::Duration;
        use vte::prelude::*;
        let pane = crate::ui::ghostty_pane::GhosttyPane::spawn(
            flowmux_core::PaneId::new(),
            flowmux_core::SurfaceId::new(),
            vec!["/bin/sleep".into(), "30".into()],
            None,
            Vec::new(),
            5_000,
            crate::ui::pane_terminal::PaneCallbacks::noop_for_test(),
        )
        .unwrap();
        let window = gtk::Window::new();
        window.set_default_size(800, 600);
        window.set_child(Some(&pane.container));
        window.present();
        // Supply terminal output directly so shell startup cannot affect the export.
        pane.widget.feed(b"root@vm:~# true\r\nroot@vm:~# ");
        gtk::glib::future_with_timeout(Duration::from_secs(5), async {
            while pane.widget.cursor_position() != (11, 1) {
                gtk::glib::timeout_future(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("VTE did not display the idle prompt");
        let snapshot = pane.scrollback_snapshot().unwrap();
        assert_eq!(
            replay_bytes(&snapshot).unwrap().as_deref(),
            Some(b"root@vm:~# true\r\n".as_slice())
        );
        pane.widget.feed(b"\r\n");
        pane.widget
            .feed(b"\x1b[1;38;2;17;34;51;48;2;68;85;102mFLOWMUX_STYLED\x1b[0m\r\nplain\r\n");
        gtk::glib::future_with_timeout(Duration::from_secs(5), async {
            while !pane
                .screen_text()
                .is_some_and(|text| text.lines().any(|line| line.trim_end() == "plain"))
            {
                gtk::glib::timeout_future(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("VTE did not display the test output");

        let snapshot = pane
            .scrollback_snapshot()
            .expect("VTE should export terminal history");
        assert_eq!(snapshot.format(), TerminalScrollbackFormat::VteHtml);
        assert!(
            !snapshot.content().is_empty(),
            "VTE snapshot unexpectedly empty"
        );

        let replay = String::from_utf8(replay_bytes(&snapshot).unwrap().unwrap()).unwrap();
        assert!(
            replay.contains("\x1b[1;38;2;17;34;51;48;2;68;85;102mFLOWMUX_STYLED"),
            "VTE foreground, background, and bold attributes must survive replay; snapshot: {}; replay: {replay:?}",
            snapshot.content()
        );
        let history: String = (0..500).map(|i| format!("H{i:04} 한글\r\n")).collect();
        pane.widget.feed(history.as_bytes());
        gtk::glib::timeout_future(std::time::Duration::from_millis(100)).await;
        let adjustment = pane.widget.vadjustment().unwrap();
        adjustment.set_value(adjustment.lower() + 100.0);
        gtk::glib::timeout_future(std::time::Duration::from_millis(30)).await;
        let position = adjustment.value();
        let snapshot = pane.scrollback_snapshot().unwrap();
        assert!(snapshot.content().contains("H0000"));
        assert!(snapshot.content().contains("H0499"));
        assert!(snapshot.content().len() <= TERMINAL_SCROLLBACK_MAX_BYTES);
        assert_eq!(adjustment.value(), position, "saving must not scroll VTE");
        let replay = String::from_utf8(replay_bytes(&snapshot).unwrap().unwrap()).unwrap();
        assert!(replay.contains("H0000 한글\r\n"));
        assert!(replay.contains("H0499 한글\r\n"));
        // Cross multiple export chunks inside one soft-wrapped logical line.
        let wrapped = "한글abcd".repeat(pane.widget.column_count() as usize * 20);
        pane.widget
            .feed(format!("\r\n{wrapped}\r\nEND\r\n").as_bytes());
        gtk::glib::timeout_future(std::time::Duration::from_millis(100)).await;
        let snapshot = pane.scrollback_snapshot().unwrap();
        let replay = String::from_utf8(replay_bytes(&snapshot).unwrap().unwrap()).unwrap();
        assert!(
            replay.contains(&wrapped),
            "chunk boundaries must preserve soft wraps"
        );
        let large = "colored history\r\n".repeat(25_000);
        pane.widget.feed(large.as_bytes());
        gtk::glib::timeout_future(std::time::Duration::from_millis(200)).await;
        let snapshot = pane.scrollback_snapshot().unwrap();
        assert!(snapshot.content().len() <= TERMINAL_SCROLLBACK_MAX_BYTES);
        assert!(!snapshot.content().contains("H0000"));
        pane.close_pty();
        window.close();
    }
}
