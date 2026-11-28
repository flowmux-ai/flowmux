// SPDX-License-Identifier: GPL-3.0-or-later

use super::commands::{self, Run};
use super::*;

pub(super) async fn boot(
    wire: &mut Wire,
    session: &mut Session,
    cwd: &Path,
    native_id: Option<&str>,
    fork: &Fork,
) -> Result<()> {
    wire.rpc(
        "initialize",
        json!({
            "clientInfo":{"name":"flowmux","title":"Flowmux","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        }),
    )
    .await?;
    wire.notify("initialized", json!({})).await?;
    session.catalog.commands = commands::CODEX
        .iter()
        .map(|command| SlashCommand::new(command.name, command.description, command.hint))
        .collect();
    // Older Codex releases have no skill listing; chat still works without skills.
    if let Ok(list) = wire.rpc("skills/list", json!({"cwds":[cwd]})).await {
        let skills = values(&list["data"])
            .flat_map(|entry| values(&entry["skills"]))
            .filter(|skill| skill["enabled"] != false)
            .filter_map(|skill| {
                let name = skill["name"].as_str()?;
                let description = skill["shortDescription"]
                    .as_str()
                    .unwrap_or(str_at(skill, "description"));
                let mut command = SlashCommand::new(name, description, "");
                command.skill = true;
                command.path = Some(skill["path"].as_str()?.into());
                Some(command)
            });
        let budget = MAX_COMMANDS.saturating_sub(session.catalog.commands.len());
        session.catalog.commands.extend(skills.take(budget));
    }

    let mut cursor: Option<String> = None;
    for _ in 0..8 {
        let page = wire
            .rpc(
                "model/list",
                json!({"cursor":cursor,"limit":100,"includeHidden":false}),
            )
            .await?;
        for model in values(&page["data"]).filter(|model| model["hidden"] != true) {
            let id = str_at(model, "model");
            if id.is_empty() {
                continue;
            }
            session.catalog.models.choices.push(Choice::new(
                id,
                str_at(model, "displayName"),
                str_at(model, "description"),
            ));
            if model["isDefault"] == true {
                session.catalog.models.current = Some(id.into());
            }
            session.catalog.model_efforts.insert(
                id.into(),
                Menu {
                    choices: values(&model["supportedReasoningEfforts"])
                        .map(|effort| {
                            let key = str_at(effort, "reasoningEffort");
                            Choice::new(key, key, str_at(effort, "description"))
                        })
                        .collect(),
                    current: model["defaultReasoningEffort"].as_str().map(str::to_owned),
                },
            );
            let speeds: Vec<_> = values(&model["serviceTiers"])
                .map(|tier| {
                    Choice::new(
                        str_at(tier, "id"),
                        str_at(tier, "name"),
                        str_at(tier, "description"),
                    )
                })
                .collect();
            if !speeds.is_empty() {
                session.catalog.model_speeds.insert(
                    id.into(),
                    Menu {
                        choices: speeds,
                        current: model["defaultServiceTier"].as_str().map(str::to_owned),
                    },
                );
            }
        }
        let next = page["nextCursor"].as_str().map(str::to_owned);
        if next.is_none() || next == cursor {
            break;
        }
        cursor = next;
    }
    session.catalog.access = Menu {
        current: Some("workspace".into()),
        choices: vec![
            Choice::new(
                "read-only",
                "Read-only",
                "Read files. Write and elevation requests are disabled.",
            ),
            Choice::new(
                "workspace",
                "Workspace",
                "Write in the working directory. Other actions can request approval.",
            ),
            Choice::new(
                "full-access",
                "Full Access",
                "Run with full filesystem and network access for this chat.",
            ),
        ],
    };
    session.catalog.plan = true;
    session.catalog.images = true;
    let mut request = json!({
        "cwd":cwd, "sandbox":"workspace-write", "approvalPolicy":"on-request", "approvalsReviewer":"user",
    });
    let method = if let Some(id) = &fork.from {
        // Codex copies the thread into a new one, whose ID the chat then records; a rewind
        // keeps the turns through the one before the rewound message.
        request["threadId"] = json!(id);
        request["excludeTurns"] = json!(true);
        if let Some(turn) = &fork.at {
            request["lastTurnId"] = json!(turn);
        }
        "thread/fork"
    } else if let Some(id) = native_id {
        request["threadId"] = json!(id);
        request["excludeTurns"] = json!(true);
        "thread/resume"
    } else {
        // A new thread has used no tokens, so its first turn's use is known too.
        session.usage_total = Some((0, 0));
        "thread/start"
    };
    let started = wire.rpc(method, request).await?;
    session.key = started["thread"]["id"]
        .as_str()
        .context("Missing Codex thread ID")?
        .into();
    Ok(())
}

fn turn_settings(settings: &Settings, cwd: &Path) -> (Value, &'static str) {
    if settings.plan || settings.access.as_deref() == Some("read-only") {
        return (json!({"type":"readOnly","networkAccess":false}), "never");
    }
    if settings.access.as_deref() == Some("full-access") {
        return (json!({"type":"dangerFullAccess"}), "never");
    }
    (
        json!({"type":"workspaceWrite","writableRoots":[cwd],"networkAccess":false,
        "excludeTmpdirEnvVar":true,"excludeSlashTmp":true}),
        "on-request",
    )
}

pub(super) async fn send(
    wire: &mut Wire,
    session: &Session,
    cwd: &Path,
    text: &str,
    settings: &Settings,
    images: &[PathBuf],
) -> Result<u64> {
    match commands::codex(text).filter(|_| images.is_empty()) {
        Some((Run::Compact, _)) => {
            return wire
                .request("thread/compact/start", json!({"threadId":session.key}))
                .await;
        }
        Some((Run::Review, instructions)) => {
            let target = if instructions.is_empty() {
                json!({"type":"uncommittedChanges"})
            } else {
                json!({"type":"custom","instructions":instructions})
            };
            return wire
                .request(
                    "review/start",
                    json!({"threadId":session.key,"target":target,"delivery":"inline"}),
                )
                .await;
        }
        None => {}
    }
    let (sandbox, approval) = turn_settings(settings, cwd);
    // Codex names a skill as `$name` and attaches the skill file as an input item.
    let skill = text.strip_prefix('/').and_then(|rest| {
        let name = rest.split(char::is_whitespace).next()?;
        session
            .catalog
            .commands
            .iter()
            .find(|command| command.skill && command.name == name)
            .and_then(|command| Some((command.name.clone(), command.path.clone()?)))
    });
    let text = match &skill {
        Some(_) => format!("${}", &text[1..]),
        None => text.to_owned(),
    };
    let prompt = if settings.plan {
        format!("Plan only. Investigate the request and present a concrete plan. Do not change files.\n\n{text}")
    } else {
        text
    };
    let mut input = input_items(&prompt, images);
    if let Some((name, path)) = skill {
        input.push(json!({"type":"skill","name":name,"path":path}));
    }
    let mut request = json!({
        "threadId":session.key, "input":input,
        "clientUserMessageId":uuid::Uuid::new_v4().to_string(),
        "model":settings.model, "effort":settings.effort, "summary":"auto",
        "sandboxPolicy":sandbox, "approvalPolicy":approval, "approvalsReviewer":"user",
    });
    if let Some(speed) = &settings.speed {
        request["serviceTier"] = json!(speed);
    }
    wire.request("turn/start", request).await
}

fn input_items(text: &str, images: &[PathBuf]) -> Vec<Value> {
    let mut input = Vec::new();
    if !text.trim().is_empty() || images.is_empty() {
        input.push(json!({"type":"text","text":text,"text_elements":[]}));
    }
    input.extend(
        images
            .iter()
            .map(|path| json!({"type":"localImage","path":path})),
    );
    input
}

pub(super) async fn steer(
    wire: &mut Wire,
    thread: &str,
    turn: &mut Turn,
    message: Message,
    images: &[PathBuf],
) -> Result<()> {
    let Some(turn_id) = turn.remote_id.as_deref() else {
        return Ok(());
    };
    let request = wire
        .request(
            "turn/steer",
            json!({
                "threadId":thread, "expectedTurnId":turn_id,
                "input":input_items(&message.text, images),
                "clientUserMessageId":uuid::Uuid::new_v4().to_string(),
            }),
        )
        .await?;
    turn.steer = Some((request, message));
    Ok(())
}

pub(super) async fn interrupt(wire: &mut Wire, thread: &str, turn: &mut Turn) -> Result<()> {
    if let Some(turn_id) = turn
        .remote_id
        .as_ref()
        .filter(|_| turn.interrupt_request.is_none())
    {
        turn.interrupt_request = Some(
            wire.request(
                "turn/interrupt",
                json!({"threadId":thread,"turnId":turn_id}),
            )
            .await?,
        );
    }
    Ok(())
}

pub(super) async fn frame(
    wire: &mut Wire,
    session: &mut Session,
    events: &Sender<Event>,
    frame: &Value,
) -> Result<()> {
    let method = str_at(frame, "method");
    let params = &frame["params"];
    let relevant = params["threadId"].as_str().is_none_or(|thread| {
        thread == session.key
            || session
                .active
                .as_ref()
                .and_then(|turn| turn.review_thread.as_deref())
                == Some(thread)
    });
    // Codex may accept a steer just before its turn ends; resending it would duplicate it.
    if let Some((_, message)) = session
        .late_steer
        .take_if(|(request, _)| method.is_empty() && frame["id"].as_u64() == Some(*request))
    {
        return emit(
            events,
            match response(frame) {
                Ok(_) => Event::Steered { message },
                Err(error) => Event::SteerRejected(error.to_string()),
            },
        )
        .await;
    }
    if method == "account/rateLimits/updated" {
        let limits = &params["rateLimits"];
        let primary = &limits["primary"];
        let used_percent = primary["usedPercent"]
            .as_u64()
            .map(|used| used.min(100) as u8);
        let limit = Event::Limit {
            reached: !limits["rateLimitReachedType"].is_null() || used_percent == Some(100),
            used_percent,
            resets_at: reset_seconds(&primary["resetsAt"]),
        };
        return emit(events, limit).await;
    }
    if method == "thread/tokenUsage/updated" {
        let usage = &params["tokenUsage"];
        let total = &usage["total"];
        if let (Some(input), Some(output), true) = (
            total["inputTokens"].as_u64(),
            total["outputTokens"].as_u64(),
            params["threadId"].as_str() == Some(session.key.as_str()),
        ) {
            // A resumed thread's totals before its first report are unknown; skip that turn.
            if let (Some(turn), Some(before)) = (session.active.as_mut(), session.usage_total) {
                turn.usage_from.get_or_insert(before);
            }
            session.usage_total = Some((input, output));
        }
        if let (Some(used), Some(window), true) = (
            usage["last"]["totalTokens"].as_u64(),
            usage["modelContextWindow"]
                .as_u64()
                .filter(|window| *window > 0),
            params["threadId"].as_str() == Some(session.key.as_str()),
        ) {
            emit(events, Event::Usage { used, window }).await?;
        }
        return Ok(());
    }
    let Some(turn) = session.active.as_mut().filter(|_| relevant) else {
        if !method.is_empty() && frame.get("id").is_some() {
            wire.unsupported(&frame["id"]).await?;
        }
        return Ok(());
    };
    if method.is_empty() {
        if frame["id"].as_u64() == turn.request {
            let result = match response(frame) {
                Ok(result) => result,
                Err(error) => {
                    session.active = None;
                    return emit(events, Event::Rejected(error.to_string())).await;
                }
            };
            turn.remote_id = result["turn"]["id"]
                .as_str()
                .map(str::to_owned)
                .or(turn.remote_id.take());
            turn.review_thread = result["reviewThreadId"]
                .as_str()
                .filter(|thread| *thread != session.key)
                .map(str::to_owned);
            emit(events, Event::SettingsApplied(turn.settings.clone())).await?;
            if turn.stop {
                interrupt(wire, &session.key, turn).await?;
            }
        } else if let Some((_, message)) = turn
            .steer
            .take_if(|(request, _)| frame["id"].as_u64() == Some(*request))
        {
            emit(
                events,
                match response(frame) {
                    Ok(_) => Event::Steered { message },
                    Err(error) => Event::SteerRejected(error.to_string()),
                },
            )
            .await?;
        } else if frame["id"].as_u64() == turn.interrupt_request && frame.get("error").is_some() {
            turn.stop = false;
            turn.stop_deadline = None;
            turn.interrupt_request = None;
            emit(
                events,
                Event::StopFailed("Could not stop the Codex turn.".into()),
            )
            .await?;
        }
        return Ok(());
    }
    let remote = params["turnId"]
        .as_str()
        .or_else(|| params["turn"]["id"].as_str());
    if turn
        .remote_id
        .as_deref()
        .zip(remote)
        .is_some_and(|(active, incoming)| active != incoming)
    {
        if frame.get("id").is_some() {
            wire.unsupported(&frame["id"]).await?;
        }
        return Ok(());
    }
    if turn.remote_id.is_none() {
        turn.remote_id = remote.map(str::to_owned);
        if turn.stop {
            interrupt(wire, &session.key, turn).await?;
        }
    }
    if frame.get("id").is_some() {
        return request(wire, turn, events, frame).await;
    }
    match method {
        "item/agentMessage/delta" | "item/reasoning/summaryTextDelta" | "item/plan/delta" => {
            let id = str_at(params, "itemId");
            let delta = str_at(params, "delta");
            if id.is_empty() || delta.is_empty() {
                return Ok(());
            }
            let (kind, id) = match method {
                "item/reasoning/summaryTextDelta" => (
                    TextKind::Reasoning,
                    format!("{id}:{}", params["summaryIndex"]),
                ),
                _ => (TextKind::Answer, id.into()),
            };
            emit(
                events,
                Event::Text {
                    id,
                    kind,
                    text: clip(delta, MAX_DETAIL),
                    append: true,
                },
            )
            .await?;
        }
        "item/started" | "item/completed" => {
            let item = &params["item"];
            let running = method == "item/started";
            let id = str_at(item, "id");
            match str_at(item, "type") {
                "agentMessage" | "plan" if !running => {
                    let text = str_at(item, "text");
                    if !text.is_empty() {
                        emit(
                            events,
                            Event::Text {
                                id: id.into(),
                                kind: TextKind::Answer,
                                text: clip(text, MAX_DETAIL),
                                append: false,
                            },
                        )
                        .await?;
                    }
                }
                "exitedReviewMode" if !running => {
                    emit(
                        events,
                        Event::Text {
                            id: id.into(),
                            kind: TextKind::Answer,
                            text: clip(str_at(item, "review"), MAX_DETAIL),
                            append: false,
                        },
                    )
                    .await?;
                }
                "imageView" | "imageGeneration" if !running => {
                    let path = item["path"].as_str().or(item["savedPath"].as_str());
                    if let Some(path) = path.filter(|path| !path.is_empty()) {
                        let path = Path::new(path);
                        let alt = match item["revisedPrompt"].as_str() {
                            Some(prompt) if !prompt.trim().is_empty() => prompt.into(),
                            _ => path
                                .file_name()
                                .map_or("Image".into(), |name| name.to_string_lossy()),
                        };
                        images::show(turn, events, format!("image:{id}"), &alt, path).await?;
                    }
                }
                "reasoning" if !running => {
                    for (i, summary) in values(&item["summary"])
                        .filter_map(Value::as_str)
                        .enumerate()
                    {
                        emit(
                            events,
                            Event::Text {
                                id: format!("{id}:{i}"),
                                kind: TextKind::Reasoning,
                                text: clip(summary, MAX_DETAIL),
                                append: false,
                            },
                        )
                        .await?;
                    }
                }
                _ => {
                    if let Some(work) = item_work(item, running) {
                        turn.work.insert(work.id.clone(), work.clone());
                        emit(events, Event::Work(work)).await?;
                    }
                }
            }
        }
        "turn/plan/updated" => {
            let detail = values(&params["plan"])
                .map(|step| {
                    let mark = match str_at(step, "status") {
                        "completed" => "✓",
                        "inProgress" => "→",
                        _ => "○",
                    };
                    format!("{mark} {}", str_at(step, "step"))
                })
                .collect::<Vec<_>>()
                .join("\n");
            emit(
                events,
                Event::Work(Work {
                    id: "turn-plan".into(),
                    title: "Plan".into(),
                    detail: clip(&detail, MAX_DETAIL),
                    running: false,
                    failed: false,
                    read: false,
                    changes: Vec::new(),
                    check: None,
                    parent: None,
                    agent: None,
                }),
            )
            .await?;
        }
        // Some releases end a compaction with this notification alone.
        "thread/compacted" if turn.compact => {
            emit(
                events,
                Event::Text {
                    id: "compact".into(),
                    kind: TextKind::Answer,
                    text: "Conversation compacted.".into(),
                    append: false,
                },
            )
            .await?;
            settle(session, events, "Completed", None).await?;
        }
        "turn/completed" => {
            if let Some(id) = params["turn"]["id"].as_str() {
                emit(events, Event::Checkpoint(id.into())).await?;
            }
            if let (Some((input, output)), Some((from_input, from_output))) =
                (session.usage_total, turn.usage_from)
            {
                let (input, output) = (
                    input.saturating_sub(from_input),
                    output.saturating_sub(from_output),
                );
                emit(
                    events,
                    Event::Spent {
                        input,
                        output,
                        cost: None,
                    },
                )
                .await?;
            }
            let compact = turn.compact;
            let result = &params["turn"];
            let detail = result["error"]["message"].as_str().map(|s| clip(s, 2048));
            let status = match str_at(result, "status") {
                "completed" => "Completed",
                "interrupted" => "Stopped",
                _ => "Failed",
            };
            if compact && status == "Completed" {
                emit(
                    events,
                    Event::Text {
                        id: "compact".into(),
                        kind: TextKind::Answer,
                        text: "Conversation compacted.".into(),
                        append: false,
                    },
                )
                .await?;
            }
            settle(session, events, status, detail).await?;
        }
        _ => {}
    }
    Ok(())
}

fn item_work(item: &Value, running: bool) -> Option<Work> {
    let name = str_at(item, "type");
    let failed = matches!(str_at(item, "status"), "failed" | "declined" | "cancelled")
        || item["exitCode"].as_i64().is_some_and(|code| code != 0);
    let mut work = Work {
        id: str_at(item, "id").into(),
        title: String::new(),
        detail: String::new(),
        running,
        failed,
        read: false,
        changes: Vec::new(),
        check: None,
        parent: None,
        agent: None,
    };
    match name {
        "commandExecution" => {
            let command = str_at(item, "command");
            work.title = format!("Command · {}", clip(command, 150));
            let actions = &item["commandActions"];
            work.read = actions.as_array().is_some_and(|actions| {
                !actions.is_empty()
                    && actions.iter().all(|action| {
                        matches!(str_at(action, "type"), "read" | "listFiles" | "search")
                    })
            });
            if work.read {
                work.title = format!("Read · {}", clip(command, 150));
            }
            work.detail = format!(
                "{}\n{}\n{}",
                str_at(item, "cwd"),
                command,
                str_at(item, "aggregatedOutput")
            );
            if let Some(code) = item["exitCode"].as_i64() {
                let label = format!("Exit code {code}");
                work.detail.push_str(&format!("\n{label}"));
                work.check = Some(format!("{} · {label}", clip(command, 240)));
            }
        }
        "fileChange" => {
            work.title = "File changes".into();
            work.changes = values(&item["changes"])
                .take(100)
                .filter_map(|change| {
                    let path = change["path"].as_str()?;
                    Some(Change {
                        path: path.into(),
                        diff: clip(str_at(change, "diff"), 8192),
                    })
                })
                .collect();
            work.detail = work
                .changes
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>()
                .join("\n");
        }
        "webSearch" => {
            work.title = "Web search".into();
            work.detail = str_at(item, "query").into();
        }
        "mcpToolCall" | "dynamicToolCall" => {
            work.title = format!("Tool · {}", str_at(item, "tool"));
            work.detail = item
                .get("result")
                .filter(|value| !value.is_null())
                .map(Value::to_string)
                .unwrap_or_default();
        }
        // ponytail: the subagent's own items arrive on its thread, which the chat does not
        // follow; this row shows the call and each agent's reported state.
        "collabAgentToolCall" => {
            let prompt = str_at(item, "prompt");
            let line = prompt.lines().find(|line| !line.trim().is_empty());
            work.title = match (str_at(item, "tool"), line) {
                ("spawnAgent", Some(line)) => format!("Agent · {}", clip(line.trim(), 150)),
                ("spawnAgent", None) => "Agent".into(),
                ("wait", _) => "Agent · Wait".into(),
                ("closeAgent", _) => "Agent · Close".into(),
                (tool, _) => format!("Agent · {tool}"),
            };
            let mut detail = vec![prompt.to_owned()];
            if let Some(states) = item["agentsStates"].as_object() {
                for (thread, state) in states {
                    let status = str_at(state, "status");
                    detail.push(match state["message"].as_str() {
                        Some(message) => format!("{thread} · {status}\n{message}"),
                        None => format!("{thread} · {status}"),
                    });
                }
            }
            work.detail = detail.join("\n\n");
        }
        _ => return None,
    }
    work.detail = clip(work.detail.trim(), MAX_DETAIL);
    Some(work)
}

async fn request(
    wire: &mut Wire,
    turn: &mut Turn,
    events: &Sender<Event>,
    frame: &Value,
) -> Result<()> {
    let params = &frame["params"];
    let method = str_at(frame, "method");
    let id = frame["id"].clone();
    if method == "item/tool/requestUserInput" {
        let questions: Vec<_> = values(&params["questions"])
            .take(12)
            .map(|question| Question {
                id: str_at(question, "id").into(),
                title: clip(str_at(question, "question"), 1024),
                options: values(&question["options"])
                    .map(|option| str_at(option, "label").to_owned())
                    .collect(),
                secret: question["isSecret"] == true,
                descriptions: values(&question["options"])
                    .map(|option| str_at(option, "description").to_owned())
                    .collect(),
                multiple: false,
            })
            .collect();
        let ids = questions
            .iter()
            .map(|question| (question.id.clone(), question.secret))
            .collect();
        return register_prompt(
            turn,
            events,
            id,
            "Question from Codex",
            "",
            vec!["Answer".into()],
            questions,
            Reply::CodexQuestions(ids),
        )
        .await;
    }
    let read_only = turn.settings.plan || turn.settings.access.as_deref() == Some("read-only");
    let mut detail = str_at(params, "reason").to_owned();
    let show = |section: &str, detail: &mut String| {
        if !section.is_empty() {
            if !detail.is_empty() {
                detail.push('\n');
            }
            detail.push_str(section);
        }
    };
    let mut allow = true;
    let reply = match method {
        "item/commandExecution/requestApproval" => {
            let work = turn.work.get(str_at(params, "itemId"));
            let command = str_at(params, "command");
            show(str_at(params, "cwd"), &mut detail);
            show(command, &mut detail);
            if command.is_empty() {
                if let Some(work) = work {
                    show(&work.detail, &mut detail);
                } else {
                    allow = false;
                }
            }
            "Allow command"
        }
        "item/fileChange/requestApproval" => {
            let work = turn.work.get(str_at(params, "itemId"));
            if let Some(work) = work {
                show(&work.detail, &mut detail);
                for change in &work.changes {
                    show(&change.diff, &mut detail);
                }
            }
            show(str_at(params, "grantRoot"), &mut detail);
            allow = work.is_some_and(|work| !work.detail.is_empty())
                || !str_at(params, "grantRoot").is_empty();
            "Allow file changes"
        }
        "item/permissions/requestApproval" => {
            let requested = &params["permissions"];
            show(&requested.to_string(), &mut detail);
            let mut labels = vec!["Deny".into()];
            let mut responses = vec![json!({"permissions":{},"scope":"turn"})];
            if requested.is_object() && !read_only && detail.len() <= MAX_DETAIL {
                labels.insert(0, "Allow for this turn".into());
                responses.insert(0, json!({"permissions": requested, "scope":"turn"}));
            }
            return register_prompt(
                turn,
                events,
                id,
                "Permissions request",
                &detail,
                labels,
                Vec::new(),
                Reply::Rpc(responses),
            )
            .await;
        }
        _ => return wire.unsupported(&id).await,
    };
    let mut labels = vec!["Deny".into()];
    let mut responses = vec![json!({"decision":"decline"})];
    if allow
        && !read_only
        && detail.len() <= MAX_DETAIL
        && (params["availableDecisions"].is_null()
            || values(&params["availableDecisions"]).any(|choice| choice == "accept"))
    {
        labels.insert(0, "Allow once".into());
        responses.insert(0, json!({"decision":"accept"}));
    }
    register_prompt(
        turn,
        events,
        id,
        reply,
        &detail,
        labels,
        Vec::new(),
        Reply::Rpc(responses),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subagent_calls_show_the_task_and_each_agent_state() {
        let item = json!({"type":"collabAgentToolCall","id":"c1","tool":"spawnAgent","status":"completed",
            "senderThreadId":"main","receiverThreadIds":["child"],"prompt":"\nAudit the parser\nin detail",
            "agentsStates":{"child":{"status":"completed","message":"No issues."}}});
        let work = item_work(&item, false).unwrap();
        assert_eq!(work.title, "Agent · Audit the parser");
        assert_eq!(
            work.detail,
            "Audit the parser\nin detail\n\nchild · completed\nNo issues."
        );
        assert!(!work.failed);
        let wait = json!({"type":"collabAgentToolCall","id":"c2","tool":"wait","status":"failed",
            "receiverThreadIds":["child"],"agentsStates":{}});
        let work = item_work(&wait, false).unwrap();
        assert_eq!((work.title.as_str(), work.failed), ("Agent · Wait", true));
    }

    /// Only the conversation's own thread reports context use, with or without a turn.
    #[tokio::test]
    async fn token_usage_of_the_conversation_reports_context_use() {
        let mut wire = Wire::start(
            Provider::Codex,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.key = "thread-1".into();
        let (events, received) = async_channel::unbounded();
        let usage = |thread: &str, total: u64| {
            json!({"method":"thread/tokenUsage/updated","params":{"threadId":thread,"turnId":"t",
                "tokenUsage":{"last":{"totalTokens":total},"total":{"totalTokens":total * 3},
                "modelContextWindow":272000}}})
        };
        for input in [usage("thread-1", 54400), usage("review-thread", 1000)] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut reported = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Usage { used, window } = event {
                reported.push((used, window));
            }
        }
        assert_eq!(reported, [(54400, 272000)]);
    }

    /// A turn reports the tokens it added to the thread's totals; a resumed thread's first
    /// turn, whose starting totals are unknown, reports none.
    #[tokio::test]
    async fn a_turn_reports_the_tokens_it_spent() {
        let mut wire = Wire::start(
            Provider::Codex,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.key = "thread-1".into();
        let (events, received) = async_channel::unbounded();
        let usage = |input: u64, output: u64| {
            json!({"method":"thread/tokenUsage/updated","params":{"threadId":"thread-1","turnId":"t",
                "tokenUsage":{"last":{"totalTokens":1},"total":{"inputTokens":input,"outputTokens":output},
                "modelContextWindow":272000}}})
        };
        let completed = json!({"method":"turn/completed","params":{"threadId":"thread-1",
            "turn":{"status":"completed"}}});
        // Resumed: the totals before the first report are unknown.
        session.active = Some(Turn::default());
        for input in [usage(9000, 300), completed.clone()] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        session.active = Some(Turn::default());
        for input in [usage(12000, 500), usage(15000, 700), completed] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut spent = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Spent { input, output, .. } = event {
                spent.push((input, output));
            }
        }
        assert_eq!(spent, [(6000, 400)]);
    }

    #[tokio::test]
    async fn codex_rate_limits_report_the_limit() {
        let mut wire = Wire::start(
            Provider::Codex,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        let (events, received) = async_channel::unbounded();
        let update = json!({"method":"account/rateLimits/updated","params":{"rateLimits":{
            "primary":{"usedPercent":92,"resetsAt":1_800_000_000_000_i64},"rateLimitReachedType":null}}});
        frame(&mut wire, &mut session, &events, &update)
            .await
            .unwrap();
        let Event::Limit {
            reached,
            used_percent,
            resets_at,
        } = received.try_recv().unwrap()
        else {
            panic!("no limit");
        };
        assert!(!reached);
        // Milliseconds read as seconds.
        assert_eq!((used_percent, resets_at), (Some(92), Some(1_800_000_000)));
    }

    /// A secret answer reaches Codex, but the chat shows and saves it hidden.
    #[tokio::test]
    async fn a_secret_answer_goes_to_codex_only() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let echo = directory.path().join("codex");
        std::fs::write(&echo, "#!/bin/sh\nexec cat\n").unwrap();
        std::fs::set_permissions(&echo, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut wire = Wire::start(
            Provider::Codex,
            &echo,
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.key = "thread-1".into();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        let ask = json!({"id":7,"method":"item/tool/requestUserInput","params":{"threadId":"thread-1",
            "questions":[{"id":"token","question":"API token?","isSecret":true,"options":[]},
            {"id":"name","question":"Name?","options":[]}]}});
        frame(&mut wire, &mut session, &events, &ask).await.unwrap();
        let Event::Prompt(prompt) = received.try_recv().unwrap() else {
            panic!("no prompt");
        };
        assert!(prompt.questions[0].secret && !prompt.questions[1].secret);
        let turn = session.active.as_mut().unwrap();
        respond(
            &mut wire,
            turn,
            &events,
            prompt.id,
            0,
            vec!["s3cret".into(), "Ann".into()],
        )
        .await
        .unwrap();
        let reply = wire.read().await.unwrap().unwrap();
        assert_eq!(reply["result"]["answers"]["token"]["answers"][0], "s3cret");
        let Event::PromptResolved { answers, .. } = received.try_recv().unwrap() else {
            panic!("no resolution");
        };
        assert_eq!(answers, ["••••••", "Ann"]);
    }

    #[test]
    fn plan_and_read_only_do_not_inherit_full_access() {
        let mut settings = Settings {
            access: Some("full-access".into()),
            plan: true,
            ..Settings::default()
        };
        let (policy, approval) = turn_settings(&settings, Path::new("/project"));
        assert_eq!(policy["type"], "readOnly");
        assert_eq!(approval, "never");
        settings.plan = false;
        settings.access = Some("workspace".into());
        let (policy, approval) = turn_settings(&settings, Path::new("/project"));
        assert_eq!(policy["writableRoots"], json!(["/project"]));
        assert_eq!(approval, "on-request");
    }
}
