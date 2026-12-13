// SPDX-License-Identifier: GPL-3.0-or-later
//! CLI access while the desktop is disconnected. Resolve the route once on
//! the same queue as attach/detach and tab changes. Never retry a write on
//! another connection or feed terminal query responses into the PTY.
use super::*;
use alacritty_terminal::{
    event::VoidListener,
    grid::Dimensions,
    index::{Column, Line},
    term::{cell::Flags, Config, Osc52},
    vte::ansi::Processor,
    Term,
};
use serde_json::{json, Value};
use tokio::{
    sync::{oneshot, Semaphore},
    time::{timeout, Duration},
};

#[derive(Clone, Copy)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}
impl Size {
    pub const INITIAL: Self = Self {
        cols: 100,
        rows: 30,
    };
}
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.rows.into()
    }
    fn columns(&self) -> usize {
        self.cols.into()
    }
}

static REPLAY: Semaphore = Semaphore::const_new(1);
pub enum Route {
    Renderer,
    Closed,
    Write(oneshot::Receiver<io::Result<()>>),
    Screen(Size, Vec<u8>),
}

impl Host {
    pub fn terminal_route(&mut self, q: &Value) -> Result<Route> {
        let sink = self.out.0.lock().unwrap();
        if sink.client.is_some() || sink.stdio.is_some() {
            // The live view also knows the user's current scroll position.
            return Ok(Route::Renderer);
        }
        let pane: PaneId = serde_json::from_value(q["pane"].clone())?;
        if matches!(q["verb"].as_str(), Some("pane_close" | "surface_close")) {
            drop(sink);
            let surface = if q["verb"] == "surface_close" {
                Some(serde_json::from_value(q["surface"].clone())?)
            } else {
                None
            };
            self.state.cli_close(pane, surface, None)?;
            self.publish()?;
            return Ok(Route::Closed);
        }
        let space = &self.state.spaces[self.state.pane(pane)?];
        let (&id, session) = space
            .root
            .active_surface_id(pane)
            .and_then(|id| self.sessions.get_key_value(&id))
            .ok_or_else(|| anyhow!("No active terminal"))?;
        match q["verb"].as_str() {
            Some("pane_send_keys") => {
                let keys = q["keys"].as_str().ok_or_else(|| anyhow!("Expected keys"))?;
                self.team.input(id, keys);
                let (tx, rx) = oneshot::channel();
                session
                    .input
                    .try_send(InputChunk {
                        team: false,
                        bytes: keys.as_bytes().to_vec(),
                        receipt: Some(tx),
                    })
                    .map_err(|_| anyhow!("Terminal input queue full or closed"))?;
                Ok(Route::Write(rx))
            }
            Some("pane_read_screen") => Ok(Route::Screen(session.size, sink.snapshot(id)?)),
            _ => anyhow::bail!("Unknown terminal operation"),
        }
    }
}

pub async fn dispatch(events: &Events, packet: Value, idle: Duration) -> Option<Value> {
    let run = async {
        // Queue concurrent readers before taking a copy. The PTY loop never
        // waits for a parser, and even a timed-out job keeps its permit until
        // the temporary grid has been dropped.
        let permit = if packet["verb"] == "pane_read_screen" {
            Some(REPLAY.acquire().await?)
        } else {
            None
        };
        let (reply, rx) = oneshot::channel();
        daemon::send(events, Event::Terminal { packet, reply }).await?;
        match rx.await?? {
            Route::Renderer => Ok::<_, anyhow::Error>(None),
            Route::Closed => Ok(Some(json!({"ok":null}))),
            Route::Write(done) => {
                done.await??;
                Ok(Some(json!({"ok":null})))
            }
            Route::Screen(size, bytes) => {
                let text = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    screen(size, &bytes)
                })
                .await??;
                Ok(Some(json!({"screen_contents":{"text":text}})))
            }
        }
    };
    match timeout(idle, run).await {
        Ok(Ok(local)) => local,
        Ok(Err(e)) => Some(json!({"error":{"code":"invalid_argument","message":e.to_string()}})),
        Err(_) => Some(
            json!({"error":{"code":"timeout","message":"Terminal request timed out. Check the terminal before retrying."}}),
        ),
    }
}

pub(super) fn screen(size: Size, bytes: &[u8]) -> Result<String> {
    // Reuse the daemon's VT engine only on demand. No scrollback, clipboard,
    // listener, PTY replies or second persistent grid for inactive tabs.
    let config = Config {
        scrolling_history: 0,
        osc52: Osc52::Disabled,
        ..Default::default()
    };
    let mut term = Term::new(config, &size, VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, bytes);
    let mut text = String::new();
    for y in 0..size.rows {
        let mut end = text.len();
        for x in 0..size.columns() {
            let cell = &term.grid()[Line(i32::from(y))][Column(x)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            text.push(cell.c);
            if let Some(extra) = cell.zerowidth() {
                text.extend(extra)
            }
            if cell.c != ' ' || cell.zerowidth().is_some() {
                end = text.len()
            }
        }
        text.truncate(end);
        text.push('\n');
    }
    ensure!(
        text.encode_utf16().count() <= 512 * 1024,
        "Terminal screen too large"
    );
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn active_grid_handles_wide_cells_combining_marks_clears_and_cursor_moves() {
        let size = Size { cols: 10, rows: 3 };
        let bytes = "old\x1b[2J\x1b[H\x1b[32m한글e\u{301}\x1b[0m\r\nabc\rXY\x1b[K\x1b[3;4H!";
        assert_eq!(
            screen(size, bytes.as_bytes()).unwrap(),
            "한글e\u{301}\nXY\n   !\n"
        );
    }
    #[test]
    fn only_visible_rows_survive_and_query_sequences_have_no_text_or_replies() {
        let size = Size { cols: 9, rows: 2 };
        let bytes = b"drop\r\nkeep\r\nlast\x1b[6n\x1b]52;c;YWJj\x07\x1b]9;notice\x07";
        assert_eq!(screen(size, bytes).unwrap(), "keep\nlast\n");
        let alt = [bytes.as_slice(), b"\x1b[?1049h\x1b[Heditor"].concat();
        assert_eq!(screen(size, &alt).unwrap(), "editor\n\n");
        assert_eq!(
            screen(size, &[alt.as_slice(), b"\x1b[?1049l"].concat()).unwrap(),
            "keep\nlast\n"
        );
    }
}
