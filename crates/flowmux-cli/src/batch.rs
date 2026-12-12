// SPDX-License-Identifier: GPL-3.0-or-later
//! `browser run`: a bounded sequence of ordinary browser commands that stops
//! as soon as the page changes underneath it. Every step is sent once through
//! the normal request path; nothing is retried.

use super::*;

#[path = "batch_steps.rs"]
mod steps;
use steps::{Step, RECEIPT_ACTIONS, REJECTED};

#[cfg(test)]
impl Step<Request> {
    pub(crate) fn request(self) -> Request {
        self.request
    }
}

/// Parse one step (`[verb, args...]`, without the pane) as a normal command.
pub(crate) fn parse_step(
    step: &[String],
    surface: Option<SurfaceId>,
    task: Option<uuid::Uuid>,
    pane: PaneId,
) -> anyhow::Result<Step<Request>> {
    let verb = step.first().context("a run step cannot be empty")?;
    anyhow::ensure!(
        !REJECTED.contains(&verb.as_str()),
        "`{verb}` cannot run inside a batch"
    );
    let parse = |inherited: &[String]| {
        let mut argv = vec!["flowmux".to_string(), "browser".to_string()];
        argv.extend_from_slice(inherited);
        argv.extend([verb.clone(), pane.to_string()]);
        argv.extend(step[1..].iter().cloned());
        Cli::try_parse_from(&argv).map_err(|error| {
            let message = error.to_string();
            anyhow::anyhow!(
                "run step {step:?}: {}",
                message.lines().next().unwrap_or_default()
            )
        })
    };
    // Parsed on its own first: whatever the step sets itself is then visible,
    // in any spelling, and text after `--` is not mistaken for an option.
    let Cmd::Browser {
        surface: own_surface,
        task: own_task,
        receipt,
        op,
    } = parse(&[])?.cmd
    else {
        anyhow::bail!("run step {step:?} is not a browser command");
    };
    anyhow::ensure!(
        own_surface.is_none() && own_task.is_none() && !receipt.enabled,
        "run steps inherit --surface and --task from run and cannot set receipts"
    );
    anyhow::ensure!(
        !matches!(&op, BrowserOp::Eval { source: script, .. } | BrowserOp::EvalAsync { body: script, .. } if script == "-"),
        "a run step cannot read its script from stdin; pass the script as the argument"
    );
    // Options go before the verb so they stay options when the step uses `--`.
    let mut inherited = Vec::new();
    if let Some(surface) = surface {
        inherited.extend(["--surface".to_string(), surface.to_string()]);
    }
    if let Some(task) = task {
        inherited.extend(["--task".to_string(), task.to_string()]);
    }
    if RECEIPT_ACTIONS.contains(&verb.as_str()) {
        inherited.push("--receipt".into());
    }
    let cli = parse(&inherited)?;
    let compact = compact_snapshot(&cli.cmd);
    Ok(Step {
        argv: step.to_vec(),
        verb: verb.clone(),
        request: build_request(cli.cmd)?,
        compact,
    })
}

fn wrap(request: Request, surface: Option<SurfaceId>, task: Option<uuid::Uuid>) -> Request {
    let request = match task {
        Some(task) => Request::BrowserWithTask {
            task,
            request: Box::new(request),
        },
        None => request,
    };
    match surface {
        Some(surface) => Request::BrowserOnSurface {
            surface,
            request: Box::new(request),
        },
        None => request,
    }
}

fn result_value(response: &Response) -> Result<serde_json::Value, serde_json::Value> {
    match response {
        Response::BrowserOk => Ok("ok".into()),
        Response::BrowserBoolResult { value } => Ok((*value).into()),
        Response::BrowserResult { value } => {
            Ok(serde_json::from_str(value).unwrap_or_else(|_| value.clone().into()))
        }
        Response::Error(error) => Err(serde_json::to_value(error).unwrap_or_default()),
        other => Err(format!("unexpected response: {other:?}").into()),
    }
}

/// Current document generation and whether a page dialog is pending. The
/// diagnose query reports both without adding a task result for each check.
async fn observe(
    client: &Client,
    pane: PaneId,
    surface: Option<SurfaceId>,
    task: Option<uuid::Uuid>,
) -> anyhow::Result<(serde_json::Value, bool)> {
    let report = result_value(
        &client
            .call(wrap(Request::BrowserDiagnose { pane }, surface, task))
            .await?,
    )
    .map_err(|error| anyhow::anyhow!("browser tab is not available: {error}"))?;
    Ok((
        report["observation"]["document_generation"].clone(),
        report["pending_dialog"] == true,
    ))
}

pub(crate) async fn run(
    client: &Client,
    surface: Option<SurfaceId>,
    task: Option<uuid::Uuid>,
    pane: PaneId,
    steps: &str,
) -> anyhow::Result<serde_json::Value> {
    steps::run(
        steps,
        |step| parse_step(step, surface, task, pane),
        || observe(client, pane, surface, task),
        |request| client.call(request),
        |response, compact| {
            if compact {
                output::compact_browser_snapshot(response)?;
            }
            Ok(result_value(response))
        },
    )
    .await
}
