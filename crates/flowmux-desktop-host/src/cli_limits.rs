// SPDX-License-Identifier: GPL-3.0-or-later
use serde_json::Value;

// A live turn can contain 8 MiB of provider output plus the prompt, steers
// and JSON escaping. Keep the smaller frame for all other operations.
pub fn response_bytes(request: &Value) -> u64 {
    if request["verb"] == "chat"
        && matches!(request["request"]["op"].as_str(), Some("status" | "read"))
    {
        16 * 1024 * 1024
    } else {
        4 * 1024 * 1024
    }
}
