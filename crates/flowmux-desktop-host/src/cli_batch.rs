// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows browser run uses the same sequence and stop conditions as flowmuxctl.
use super::*;
#[path = "../../flowmux-cli/src/batch_steps.rs"]
mod steps;

fn parse_step(
    step: &[String],
    surface: Option<&str>,
    task: Option<uuid::Uuid>,
    pane: &str,
) -> Result<steps::Step<Value>> {
    let verb = step.first().context("a run step cannot be empty")?;
    ensure!(
        !verb.starts_with('-') && !steps::REJECTED.contains(&verb.as_str()),
        "`{verb}` cannot run inside a batch"
    );
    let args = ["flowmux", "browser", verb, pane]
        .into_iter()
        .chain(step[1..].iter().map(String::as_str));
    let Action::Browser {
        surface: own_surface,
        task: own_task,
        mut receipt,
        action,
    } = Cli::try_parse_from(args)?.command
    else {
        anyhow::bail!("Expected a browser command")
    };
    ensure!(
        own_surface.is_none() && own_task.is_none() && !receipt.enabled,
        "run steps inherit --surface and --task from run and cannot set receipts"
    );
    receipt.enabled = steps::RECEIPT_ACTIONS.contains(&verb.as_str());
    let compact = action.compact();
    let request = request(Action::Browser {
        surface: surface.map(str::to_owned),
        task,
        receipt,
        action,
    })?;
    Ok(steps::Step {
        argv: step.to_vec(),
        verb: verb.clone(),
        request,
        compact,
    })
}

fn value(reply: &Value) -> Result<Value, Value> {
    if let Some(error) = reply.get("error") {
        return Err(error.clone());
    }
    if reply.get("browser_ok").is_some() {
        return Ok(json!("ok"));
    }
    if let Some(b) = reply["browser_bool_result"]["value"].as_bool() {
        return Ok(json!(b));
    }
    if let Some(raw) = reply["browser_result"]["value"].as_str() {
        return Ok(serde_json::from_str(raw).unwrap_or_else(|_| json!(raw)));
    }
    Err(json!("Unexpected browser response"))
}

pub(super) fn try_run(command: &Action) -> Result<Option<Value>> {
    let Action::Browser {
        surface,
        task,
        receipt,
        action,
    } = command
    else {
        return Ok(None);
    };
    let cli_browser::Op::Run { pane, steps } = action.as_ref() else {
        return Ok(None);
    };
    ensure!(
        !receipt.enabled,
        "run adds receipts to its input steps; --receipt is not accepted"
    );
    let mut stdin = String::new();
    let input = if steps == "-" {
        std::io::stdin().read_to_string(&mut stdin)?;
        &stdin
    } else {
        steps.as_str()
    };
    let parse = |args: &[String]| parse_step(args, surface.as_deref(), *task, pane);
    let diagnose = parse(&["diagnose".into()])?.request;
    // The pipe is synchronous. Only the shared delay between steps needs a timer.
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?
        .block_on(steps::run(
            input,
            parse,
            || async {
                let report = value(&exchange(diagnose.clone())?)
                    .map_err(|e| anyhow::anyhow!("browser tab is not available: {e}"))?;
                Ok((
                    report["observation"]["document_generation"].clone(),
                    report["pending_dialog"] == true,
                ))
            },
            |packet| std::future::ready(exchange(packet)),
            |response, compact| {
                if compact && response.get("browser_result").is_some() {
                    cli_browser::shorten(response)?
                }
                Ok(value(response))
            },
        ))
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inherit_task_and_bind_receipts_only_to_input() -> Result<()> {
        let task = uuid::Uuid::new_v4();
        let parse = |args: &[&str]| {
            parse_step(
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                Some("surface:A"),
                Some(task),
                "pane:B",
            )
        };
        let packet = parse(&["fill", "REF", "--", "--task"])?.request;
        assert_eq!(packet["surface"], "A");
        assert_eq!(packet["request"]["task"], task.to_string());
        let wrapped = &packet["request"]["request"];
        assert_eq!(wrapped["verb"], "browser_receipt");
        assert_eq!(wrapped["request"]["pane"], "B");
        assert_eq!(wrapped["request"]["verb"], "browser_fill");
        let query = parse(&["snapshot", "--compact"])?;
        assert!(query.compact);
        assert_ne!(
            query.request["request"]["request"]["verb"],
            "browser_receipt"
        );
        for args in [
            &["title", "--receipt"][..],
            &["title", "--surface=A"],
            &["run", "[]"],
            &["control", "start"],
            &["task"],
            &["unknown"],
            &[],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        Ok(())
    }
}
