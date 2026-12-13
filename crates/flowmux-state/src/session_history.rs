// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared native history, plus local process launch context on Unix.

mod launch;
pub use flowmux_session_history::*;
pub use launch::SessionLaunchContext;
