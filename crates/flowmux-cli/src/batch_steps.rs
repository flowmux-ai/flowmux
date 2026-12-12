// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared flowmuxctl and desktop batch policy. The clients supply the normal
//! command parser and IPC transport. Only this loop decides whether to continue.
use anyhow::Context;
use serde_json::Value;
use std::future::Future;

/// Steps that only observe the page; they need no settle check afterwards.
const QUERIES: &[&str] = &[
    "snapshot",
    "find",
    "read",
    "links",
    "grep",
    "query",
    "options",
    "text",
    "value",
    "attr",
    "url",
    "title",
    "is-visible",
    "is-enabled",
    "is-checked",
    "count",
    "wait",
    "screenshot",
    "diagnose",
];
/// Input steps run with a receipt, which reports document changes, dialogs,
/// popups and errors without failing the request.
pub(super) const RECEIPT_ACTIONS: &[&str] = &[
    "click", "dblclick", "hover", "focus", "blur", "fill", "select", "check", "uncheck", "type",
    "press", "scroll", "pointer", "drag", "form",
];
const LOADS: &[&str] = &["navigate", "back", "forward", "reload"];
pub(super) const REJECTED: &[&str] = &["run", "record", "open", "control", "task"];
const MAX_STEPS: usize = 20;

pub(crate) struct Step<R> {
    pub(super) argv: Vec<String>,
    pub(super) verb: String,
    pub(super) request: R,
    pub(super) compact: bool,
}

pub(super) async fn run<R, T, C, O>(
    steps: &str,
    parse_step: impl Fn(&[String]) -> anyhow::Result<Step<R>>,
    observe: impl Fn() -> O,
    call: impl Fn(R) -> C,
    decode: impl Fn(&mut T, bool) -> anyhow::Result<Result<Value, Value>>,
) -> anyhow::Result<Value>
where
    C: Future<Output = anyhow::Result<T>>,
    O: Future<Output = anyhow::Result<(Value, bool)>>,
{
    let steps: Vec<Vec<String>> = serde_json::from_str(steps).context(
        "steps must be a JSON array of argument arrays without the pane, e.g. [[\"fill\",\"REF\",\"text\"],[\"press\",\"Enter\"]]",
    )?;
    anyhow::ensure!(
        (1..=MAX_STEPS).contains(&steps.len()),
        "run accepts 1 to {MAX_STEPS} steps"
    );
    // Parse every step first so a typo cannot leave a half-run batch.
    let steps = steps
        .iter()
        .map(|step| parse_step(step))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let total = steps.len();
    let (mut generation, _) = observe().await?;
    let mut rows = Vec::new();
    let mut stopped = serde_json::Value::Null;
    for (index, step) in steps.into_iter().enumerate() {
        if !stopped.is_null() {
            rows.push(serde_json::json!({"step": step.argv, "status": "not_run"}));
            continue;
        }
        let verb = step.verb.as_str();
        // Earlier steps already ran, so a lost connection is reported as a row
        // instead of discarding their results. This step may or may not have run.
        let mut response = match call(step.request).await {
            Ok(response) => response,
            Err(error) => {
                rows.push(serde_json::json!({"step": step.argv, "status": "unknown",
                    "error": format!("no response: {error:#}")}));
                stopped = serde_json::json!({"index": index, "reason": "no_response"});
                continue;
            }
        };
        let (row, reason) = match decode(&mut response, step.compact)? {
            Err(error) => (
                serde_json::json!({"status": "failed", "error": error}),
                Some("error"),
            ),
            Ok(receipt) if RECEIPT_ACTIONS.contains(&verb) => {
                let reason = if !receipt["error"].is_null() {
                    Some("error")
                } else if receipt["status"] == "dialog_pending" {
                    Some("dialog_pending")
                } else if receipt["status"] == "control_changed" {
                    Some("control_changed")
                } else if receipt["status"] == "popup_created" {
                    Some("popup_created")
                } else if receipt["document_after"] != generation {
                    Some("document_changed")
                } else {
                    None
                };
                generation = receipt["document_after"].clone();
                let status = if receipt["error"].is_null() {
                    "ok"
                } else {
                    "failed"
                };
                let mut row = serde_json::json!({"status": status,
                    "receipt": receipt["status"], "value": receipt["value"]});
                if !receipt["error"].is_null() {
                    row["error"] = receipt["error"].clone();
                }
                (row, reason)
            }
            Ok(load) if LOADS.contains(&verb) => {
                // Without --wait the new document has not loaded yet.
                let reason = if load.get("loaded").is_none() {
                    Some("navigation_started")
                } else if load["loaded"] != true {
                    Some("not_loaded")
                } else {
                    generation = load["document_generation"].clone();
                    None
                };
                (serde_json::json!({"status": "ok", "result": load}), reason)
            }
            Ok(serde_json::Value::Bool(false)) if verb == "wait" => (
                serde_json::json!({"status": "not_met", "result": false}),
                Some("condition_not_met"),
            ),
            Ok(result) => (serde_json::json!({"status": "ok", "result": result}), None),
        };
        let mut reason = reason.map(str::to_string);
        // Page effects such as navigation can follow an input slightly later.
        if reason.is_none() && !QUERIES.contains(&verb) && index + 1 < total {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            match observe().await {
                Ok((_, true)) => reason = Some("dialog_pending".into()),
                Ok((now, false)) => {
                    if now != generation {
                        reason = Some("document_changed".into());
                    }
                    generation = now;
                }
                // The step itself succeeded; the tab is gone or unreachable now.
                Err(_) => reason = Some("tab_unavailable".into()),
            }
        }
        let mut row = row;
        row["step"] = serde_json::json!(step.argv);
        rows.push(row);
        if let Some(reason) = reason {
            stopped = serde_json::json!({"index": index, "reason": reason});
        }
    }
    let completed = rows.iter().filter(|row| row["status"] == "ok").count();
    Ok(
        serde_json::json!({"steps": rows, "completed": completed, "stopped": stopped,
        "automatic_retry": false}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{cell::Cell, future::ready};
    #[tokio::test]
    async fn stops_before_replaying_input_after_a_changed_document_or_lost_response() {
        for (cause, reason, status) in [
            ("generation", "document_changed", "ok"),
            ("dialog", "dialog_pending", "ok"),
            ("loss", "no_response", "unknown"),
        ] {
            let calls = Cell::new(0);
            let result=run(
                r#"[["click","button"],["click","button"]]"#,
                |args|Ok(Step{argv:args.to_vec(),verb:"click".into(),request:(),compact:false}),
                || ready(Ok((json!(1),cause=="dialog" && calls.get()>0))),
                |()| {
                    calls.set(calls.get()+1);
                    ready(if cause=="loss" {Err(anyhow::anyhow!("offline"))} else {Ok(json!({"status":"action_returned","document_after": if cause=="generation" {2} else {1}}))})
                },
                |reply,_|Ok(Ok(reply.take())),
            ).await.unwrap();
            assert_eq!(calls.get(), 1);
            assert_eq!(result["steps"][0]["status"], status);
            assert_eq!(result["steps"][1]["status"], "not_run");
            assert_eq!(result["stopped"], json!({"index":0,"reason":reason}));
            assert_eq!(result["automatic_retry"], false);
        }
    }
}
