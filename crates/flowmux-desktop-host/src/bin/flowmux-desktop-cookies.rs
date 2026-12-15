// SPDX-License-Identifier: GPL-3.0-or-later
//! Private desktop helper. Cookie values travel only over the parent process pipe.
fn run() -> Result<serde_json::Value, String> {
    use flowmux_cookies::{import, source::BrowserId};
    use serde_json::json;
    use std::io::Read;
    let mut input = String::new();
    std::io::stdin()
        .take(1_048_577)
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    if input.len() > 1_048_576 {
        return Err("Request too large".into());
    }
    let q: serde_json::Value = serde_json::from_str(&input).map_err(|_| "Invalid request")?;
    if q["action"] == "discover" {
        let found = import::discover_profiles();
        return Ok(json!({"profiles": found.profiles.iter().map(|p| json!({
            "browser": p.browser.slug(), "name": p.name, "database": p.database
        })).collect::<Vec<_>>(), "accessDenied": found.access_denied}));
    }
    if q["action"] != "read" {
        return Err("Unknown cookie action".into());
    }
    let p = &q["profile"];
    let browser = match p["browser"].as_str() {
        Some("firefox") => BrowserId::Firefox,
        Some("chrome") => BrowserId::Chrome,
        Some("chromium") => BrowserId::Chromium,
        Some("brave") => BrowserId::Brave,
        Some("edge") => BrowserId::Edge,
        Some("arc") => BrowserId::Arc,
        _ => return Err("Unknown browser".into()),
    };
    #[cfg(windows)]
    if browser != BrowserId::Firefox {
        return Err("Only Firefox profiles are available on Windows.".into());
    }
    let profile = import::Profile {
        browser,
        name: p["name"].as_str().unwrap_or_default().into(),
        database: p["database"].as_str().ok_or("Missing profile")?.into(),
    };
    let imported = import::read(&profile, q["host"].as_str().ok_or("Missing site")?)
        .map_err(|e| e.to_string())?;
    Ok(json!({"cookies": imported.cookies, "skipped": imported.skipped}))
}

fn main() {
    let result = run();
    println!(
        "{}",
        result.unwrap_or_else(|error| serde_json::json!({"error": error}))
    );
}
