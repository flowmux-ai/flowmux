// SPDX-License-Identifier: GPL-3.0-or-later
fn main() {
    // The unoptimized clap parser for the nested browser commands exceeds
    // MSVC's default 1 MiB stack even when parsing a simple ping.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=flowmux-desktop-ctl=/STACK:8388608");
    }
}
