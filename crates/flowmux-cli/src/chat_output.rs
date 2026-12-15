// SPDX-License-Identifier: GPL-3.0-or-later
use serde_json::Value;

pub(crate) fn print(value: &Value, json: bool) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string(value)?);
        return Ok(());
    }
    let turns = value["turns"].as_array().cloned().or_else(|| {
        value
            .get("last_turn")
            .filter(|turn| !turn.is_null())
            .map(|turn| vec![turn.clone()])
    });
    if let Some(state) = value["state"].as_str() {
        println!("state: {state}");
    }
    match (value, turns) {
        (Value::Array(chats), _) => {
            for chat in chats {
                println!(
                    "{}  pane:{}  {}  {}  {}",
                    chat["surface"].as_str().unwrap_or_default(),
                    chat["pane"].as_str().unwrap_or_default(),
                    chat["agent"].as_str().unwrap_or_default(),
                    chat["state"].as_str().unwrap_or_default(),
                    chat["cwd"].as_str().unwrap_or_default(),
                );
            }
        }
        (_, Some(turns)) => {
            for turn in turns {
                println!("> {}", turn["prompt"].as_str().unwrap_or_default());
                for steered in turn["steered"].as_array().into_iter().flatten() {
                    println!("> {}", steered.as_str().unwrap_or_default());
                }
                println!("{}", turn["answer"].as_str().unwrap_or_default());
                for title in turn["waiting_for"].as_array().into_iter().flatten() {
                    println!(
                        "[waiting for input: {}]",
                        title.as_str().unwrap_or_default()
                    );
                }
                println!("[{}]", turn["status"].as_str().unwrap_or("running"));
            }
        }
        (value, None) => {
            if let Some(result) = value["result"].as_str() {
                println!("{result}");
            } else if value["state"].is_null() {
                println!("{}", serde_json::to_string_pretty(value)?);
            }
        }
    }
    Ok(())
}
