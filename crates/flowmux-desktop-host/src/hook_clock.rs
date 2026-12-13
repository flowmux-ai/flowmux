// SPDX-License-Identifier: GPL-3.0-or-later
//! QPC uses the same monotonic clock across all Windows processes on this boot.
pub const HOOK_TIMEBASE_ENV: &str = "FLOWMUX_AGENT_HOOK_TIMEBASE_NS";

fn monotonic_ns() -> Option<u64> {
    use windows_sys::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };
    let (mut ticks, mut frequency) = (0, 0);
    // SAFETY: each pointer refers to one writable LARGE_INTEGER.
    if unsafe {
        QueryPerformanceFrequency(&mut frequency) == 0 || QueryPerformanceCounter(&mut ticks) == 0
    } {
        return None;
    }
    let nanos = (u128::try_from(ticks).ok()? * 1_000_000_000)
        .checked_div(u128::try_from(frequency).ok()?)?;
    u64::try_from(nanos).ok()
}

// This file is compiled separately by the PTY host and the CLI.
#[allow(dead_code)]
pub fn hook_timebase_ns() -> Option<u64> {
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    u64::try_from(epoch.as_nanos())
        .ok()?
        .checked_sub(monotonic_ns()?)
}

#[allow(dead_code)]
pub fn hook_sequence_ns() -> Option<u64> {
    std::env::var(HOOK_TIMEBASE_ENV)
        .ok()?
        .parse::<u64>()
        .ok()?
        .checked_add(monotonic_ns()?)
}

#[test]
fn windows_hook_clock_orders_events() {
    let base = hook_timebase_ns().unwrap();
    let a = base + monotonic_ns().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert!(base + monotonic_ns().unwrap() > a);
}
