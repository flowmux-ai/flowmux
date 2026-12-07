// SPDX-License-Identifier: GPL-3.0-or-later

use super::commands::{self, Run};
use super::*;

pub(super) async fn read_catalog(wire: &mut Wire, session: &mut Session, cwd: &Path) -> Result<()> {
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
                let mut command = SlashCommand::new(name, description, "[instructions]");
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
            let tiers = values(&model["serviceTiers"]).map(|tier| {
                Choice::new(
                    str_at(tier, "id"),
                    str_at(tier, "name"),
                    str_at(tier, "description"),
                )
            });
            let speeds: Vec<_> = std::iter::once(Choice::new(
                STANDARD_SPEED,
                "Standard",
                "Codex's standard service tier.",
            ))
            .chain(tiers)
            .collect();
            if speeds.len() > 1 {
                session.catalog.model_speeds.insert(
                    id.into(),
                    Menu {
                        choices: speeds,
                        current: Some(
                            model["defaultServiceTier"]
                                .as_str()
                                .unwrap_or(STANDARD_SPEED)
                                .into(),
                        ),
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
    // Codex's own CLI starts with the configured model, effort and speed.
    if let Ok(read) = wire.rpc("config/read", json!({"cwd":cwd})).await {
        apply_config(&mut session.catalog, &read["config"]);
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
    Ok(())
}

pub(super) async fn boot(
    wire: &mut Wire,
    session: &mut Session,
    cwd: &Path,
    native_id: Option<&str>,
    fork: &Fork,
) -> Result<()> {
    read_catalog(wire, session, cwd).await?;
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

/// The speed without a service tier; a turn clears an earlier tier with null.
const STANDARD_SPEED: &str = "default";

/// Makes the configured model, effort and speed current where the models offer them.
fn apply_config(catalog: &mut Catalog, config: &Value) {
    let offered = |menu: &Menu, id: &str| menu.choices.iter().any(|choice| choice.id == id);
    if let Some(model) = config["model"].as_str() {
        if offered(&catalog.models, model) {
            catalog.models.current = Some(model.into());
        }
    }
    if let Some(effort) = config["model_reasoning_effort"].as_str() {
        for menu in catalog.model_efforts.values_mut() {
            if offered(menu, effort) {
                menu.current = Some(effort.into());
            }
        }
    }
    if let Some(tier) = config["service_tier"].as_str() {
        for menu in catalog.model_speeds.values_mut() {
            // The config can name a tier as its label does, such as `fast` for `priority`.
            if let Some(choice) = menu
                .choices
                .iter()
                .find(|choice| choice.id == tier || choice.label.eq_ignore_ascii_case(tier))
            {
                menu.current = Some(choice.id.clone());
            }
        }
    }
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
        Some((Run::Goal, args)) => {
            let thread = &session.key;
            // The user asks for each change, so Codex may act on it.
            let (method, params) = match args {
                "" => ("thread/goal/get", json!({"threadId":thread})),
                "clear" => (
                    "thread/goal/clear",
                    json!({"threadId":thread,"origin":"user"}),
                ),
                "pause" => (
                    "thread/goal/set",
                    json!({"threadId":thread,"status":"paused","origin":"user"}),
                ),
                "resume" => (
                    "thread/goal/set",
                    json!({"threadId":thread,"status":"active","origin":"user"}),
                ),
                objective => (
                    "thread/goal/set",
                    json!({"threadId":thread,"objective":objective,"status":"active","origin":"user"}),
                ),
            };
            return wire.request(method, params).await;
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
        request["serviceTier"] = json!((speed != STANDARD_SPEED).then_some(speed));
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
    // A review runs in a thread of its own, which its turn belongs to.
    let thread = turn.review_thread.as_deref().unwrap_or(thread);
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
        let thread = turn.review_thread.as_deref().unwrap_or(thread);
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
    if let Some(row) = params["threadId"]
        .as_str()
        .and_then(|thread| session.agent_threads.get(thread))
        .cloned()
    {
        return child(wire, session, events, frame, &row).await;
    }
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
    if matches!(method, "thread/goal/updated" | "thread/goal/cleared") {
        if params["threadId"].as_str() == Some(session.key.as_str()) {
            let line = if method == "thread/goal/cleared" {
                session.goal = None;
                "Goal cleared.".to_owned()
            } else {
                session.goal = Some(clip(str_at(&params["goal"], "objective"), 200));
                goal_line(&params["goal"])
            };
            emit(events, Event::Notice(line)).await?;
        }
        return Ok(());
    }
    // With a goal set, Codex begins turns of its own until the goal is met.
    if method == "turn/started"
        && session.active.is_none()
        && params["threadId"].as_str() == Some(session.key.as_str())
    {
        session.active = Some(Turn {
            remote_id: params["turn"]["id"].as_str().map(str::to_owned),
            own: true,
            ..Turn::default()
        });
        let text = match &session.goal {
            Some(goal) => format!("Codex continues toward the goal: {goal}"),
            None => "Codex began a turn of its own.".into(),
        };
        return emit(
            events,
            Event::Began {
                message: Message {
                    text,
                    images: Vec::new(),
                },
            },
        )
        .await;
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
            // A goal command's turn is Codex's answer about the goal; turns toward it follow.
            if turn.goal {
                let text = match result.get("goal") {
                    Some(Value::Null) => "This conversation has no goal.".to_owned(),
                    Some(goal) => {
                        session.goal = Some(clip(str_at(goal, "objective"), 200));
                        goal_line(goal)
                    }
                    None => {
                        session.goal = None;
                        "Goal cleared.".to_owned()
                    }
                };
                emit(
                    events,
                    Event::Text {
                        id: format!("goal:{}", frame["id"]),
                        kind: TextKind::Answer,
                        text,
                        append: false,
                        parent: None,
                    },
                )
                .await?;
                return settle(session, events, "Completed", None).await;
            }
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
    if method != "error" {
        retried(turn, events).await?;
    }
    match method {
        // Codex retries a failed request on its own; the turn is not stuck meanwhile.
        "error" if params["willRetry"] == true => {
            let mut title = "Retrying the request".to_owned();
            if let Some(error) = params["error"]["message"]
                .as_str()
                .filter(|error| !error.is_empty())
            {
                title.push_str(&format!(" · {}", clip(error, 120)));
            }
            let id = turn
                .retry
                .as_ref()
                .map_or_else(|| format!("retry:{}", wire.id()), |row| row.id.clone());
            let row = status_row(id, title, true);
            turn.retry = Some(row.clone());
            emit(events, Event::Work(row)).await?;
        }
        // A command's output as it runs; its row saves the whole output once it ends.
        "item/commandExecution/outputDelta" => {
            let id = str_at(params, "itemId");
            let Some(work) = turn.work.get(id).filter(|work| work.running) else {
                return Ok(());
            };
            let (output, shown) = turn.output.entry(id.into()).or_default();
            output.push_str(str_at(params, "delta"));
            if output.len() > LIVE_OUTPUT * 2 {
                let mut cut = output.len() - LIVE_OUTPUT;
                while !output.is_char_boundary(cut) {
                    cut += 1;
                }
                output.drain(..cut);
            }
            // A chatty command shows a few times a second, not once a line.
            let now = tokio::time::Instant::now();
            if shown.is_some_and(|at| now - at < std::time::Duration::from_millis(250)) {
                return Ok(());
            }
            *shown = Some(now);
            let mut row = work.clone();
            row.detail = format!("{}\n{}", row.detail.trim_end(), live_tail(output));
            emit(events, Event::Output(row)).await?;
        }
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
                    parent: None,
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
                                text: clip(text, MAX_ANSWER),
                                append: false,
                                parent: None,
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
                            text: clip(str_at(item, "review"), MAX_ANSWER),
                            append: false,
                            parent: None,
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
                                parent: None,
                            },
                        )
                        .await?;
                    }
                }
                // Newer releases report a subagent's start and end as activity of its own; an
                // older release's spawn call names the threads its agents run on.
                _ if is_agent_item(item) => {
                    return agent_item(session, events, item, running, None).await;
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
        // Codex compacts a long conversation on its own during a turn.
        "thread/compacted" if !turn.compact => {
            let row = status_row(
                format!("compact:{}", wire.id()),
                "Compacted context · automatic".into(),
                false,
            );
            emit(events, Event::Work(row)).await?;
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
                    parent: None,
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
                        parent: None,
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

/// Interrupts the running turn of the agent that row `id` shows; false when none runs.
/// Its parent then decides, as Codex does, whether to give it more work.
pub(super) async fn stop_agent(wire: &mut Wire, session: &Session, id: &str) -> Result<bool> {
    let Some((thread, turn)) = session.agent_turns.get(id) else {
        return Ok(false);
    };
    wire.request("turn/interrupt", json!({"threadId":thread,"turnId":turn}))
        .await?;
    Ok(true)
}

/// A subagent's own thread: its steps, words and totals go to the row of the call that
/// started it, and its approval requests to the user.
async fn child(
    wire: &mut Wire,
    session: &mut Session,
    events: &Sender<Event>,
    frame: &Value,
    row: &str,
) -> Result<()> {
    let method = str_at(frame, "method");
    let params = &frame["params"];
    if frame.get("id").is_some() && !method.is_empty() {
        // A subagent asking after its parent's turn ended gets a turn of its own for that, as a
        // Claude background agent's approvals do; it ends once they are answered.
        if session.active.is_none() {
            let name = session
                .subagents
                .get(row)
                .map(|work| work.title.trim_start_matches("Agent · ").to_owned())
                .unwrap_or_else(|| "Agent".into());
            session.active = Some(Turn {
                own: true,
                approvals: true,
                ..Turn::default()
            });
            emit(
                events,
                Event::Began {
                    message: Message {
                        text: format!("Agent needs your answer · {name}"),
                        images: Vec::new(),
                    },
                },
            )
            .await?;
        }
        let Some(turn) = session.active.as_mut() else {
            return wire.unsupported(&frame["id"]).await;
        };
        request(wire, turn, events, frame).await?;
        // A request the chat could not take leaves nothing to answer; the turn ends with it.
        if turn.approvals && turn.pending.is_empty() {
            settle(session, events, "Completed", None).await?;
        }
        return Ok(());
    }
    // An agent this subagent starts registers its thread too, so its own requests and steps
    // reach the chat; its row shows inside this one.
    if matches!(method, "item/started" | "item/completed") && is_agent_item(&params["item"]) {
        let running = method == "item/started";
        return agent_item(session, events, &params["item"], running, Some(row)).await;
    }
    let Some(work) = session.subagents.get_mut(row) else {
        return Ok(());
    };
    let Some(agent) = work.agent.as_mut() else {
        return Ok(());
    };
    match method {
        "thread/tokenUsage/updated" => {
            let Some(tokens) = params["tokenUsage"]["total"]["totalTokens"].as_u64() else {
                return Ok(());
            };
            agent.tokens = tokens;
        }
        // A new turn, such as more work from its parent, clears how the last one ended.
        "turn/started" => {
            work.running = true;
            work.failed = false;
            agent.stopped = false;
            let turn = str_at(&params["turn"], "id");
            if let (Some(thread), false) = (params["threadId"].as_str(), turn.is_empty()) {
                session
                    .agent_turns
                    .insert(row.to_owned(), (thread.to_owned(), turn.to_owned()));
            }
        }
        "turn/completed" => {
            session.agent_turns.remove(row);
            let result = &params["turn"];
            agent.duration_ms += result["durationMs"].as_u64().unwrap_or(0);
            agent.activity.clear();
            match str_at(result, "status") {
                "completed" => {}
                "interrupted" => agent.stopped = true,
                _ => {
                    work.failed = true;
                    if let Some(error) = result["error"]["message"].as_str() {
                        agent.report = clip(error, MAX_DETAIL);
                    }
                }
            }
            work.running = false;
        }
        "item/started" | "item/completed" => {
            let item = &params["item"];
            let running = method == "item/started";
            match str_at(item, "type") {
                "agentMessage" if !running => {
                    let text = str_at(item, "text");
                    if text.trim().is_empty() {
                        return Ok(());
                    }
                    if str_at(item, "phase") == "final_answer" {
                        agent.report = clip(text.trim(), MAX_DETAIL);
                    }
                    if let Some(line) = text
                        .lines()
                        .map(str::trim)
                        .rfind(|line| !line.is_empty() && !line.starts_with('<'))
                    {
                        agent.activity = clip(line, 300);
                    }
                    let update = work.clone();
                    emit(
                        events,
                        Event::Text {
                            id: format!("{row}:{}", str_at(item, "id")),
                            kind: TextKind::Answer,
                            text: clip(text, MAX_DETAIL),
                            append: false,
                            parent: Some(row.to_owned()),
                        },
                    )
                    .await?;
                    return emit(events, Event::Work(update)).await;
                }
                "userMessage" if !running && agent.prompt.is_empty() => {
                    let prompt = values(&item["content"])
                        .filter_map(|part| part["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    agent.prompt = clip(prompt.trim(), 8192);
                }
                "agentMessage" | "userMessage" | "reasoning" | "plan" => return Ok(()),
                _ => {
                    let Some(mut step) = item_work(item, running) else {
                        return Ok(());
                    };
                    step.parent = Some(row.to_owned());
                    if running {
                        agent.activity = clip(&step.title, 300);
                    } else {
                        agent.tool_uses += 1;
                    }
                    let update = work.clone();
                    // The subagent's approval requests reach the parent's turn and name this
                    // step; it must be there to show what they would change.
                    if let Some(turn) = session.active.as_mut() {
                        turn.work.insert(step.id.clone(), step.clone());
                    }
                    emit(events, Event::Work(step)).await?;
                    return emit(events, Event::Work(update)).await;
                }
            }
        }
        _ => return Ok(()),
    }
    let update = work.clone();
    emit(events, Event::Work(update)).await
}

/// Whether `item` starts or ends a subagent: the newer activity item, or an older release's
/// spawn call.
fn is_agent_item(item: &Value) -> bool {
    str_at(item, "type") == "subAgentActivity"
        || (str_at(item, "type") == "collabAgentToolCall" && str_at(item, "tool") == "spawnAgent")
}

/// Registers a subagent's thread as it starts, or ends its row, so its events and requests
/// reach the chat. `parent` is the subagent whose thread started this one, for an agent a
/// subagent spawns; its row shows the new one inside it.
async fn agent_item(
    session: &mut Session,
    events: &Sender<Event>,
    item: &Value,
    running: bool,
    parent: Option<&str>,
) -> Result<()> {
    let id = str_at(item, "id");
    if str_at(item, "type") == "subAgentActivity" {
        let thread = str_at(item, "agentThreadId");
        let kind = str_at(item, "kind");
        if kind == "started" {
            if thread.is_empty() || session.agent_threads.contains_key(thread) {
                return Ok(());
            }
            let name = str_at(item, "agentPath")
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .replace('_', " ");
            let work = Work {
                id: id.into(),
                title: match name.trim() {
                    "" => "Agent".into(),
                    name => format!("Agent · {}", clip(name, 150)),
                },
                detail: String::new(),
                running: true,
                failed: false,
                read: false,
                changes: Vec::new(),
                check: None,
                parent: parent.map(str::to_owned),
                agent: Some(Box::new(Subagent {
                    model: clip(str_at(item, "model"), 200),
                    stoppable: true,
                    ..Subagent::default()
                })),
            };
            session.agent_threads.insert(thread.into(), work.id.clone());
            session.subagents.insert(work.id.clone(), work.clone());
            if let Some(turn) = session.active.as_mut() {
                turn.work.insert(work.id.clone(), work.clone());
            }
            emit(events, Event::Work(work)).await?;
        // The parent sending the agent more input starts another of its turns.
        } else if running && kind != "interacted" {
            let Some(work) = session
                .agent_threads
                .get(thread)
                .and_then(|row| session.subagents.get_mut(row))
            else {
                return Ok(());
            };
            work.running = false;
            if let Some(agent) = work.agent.as_mut() {
                agent.activity.clear();
                agent.stopped |=
                    matches!(kind, "interrupted" | "cancelled" | "canceled" | "killed");
            }
            work.failed |= matches!(kind, "failed" | "errored");
            emit(events, Event::Work(work.clone())).await?;
        }
        return Ok(());
    }
    let Some(mut work) = item_work(item, running) else {
        return Ok(());
    };
    work.parent = parent.map(str::to_owned);
    let threads: Vec<_> = values(&item["receiverThreadIds"])
        .filter_map(Value::as_str)
        .collect();
    for thread in &threads {
        session
            .agent_threads
            .insert((*thread).into(), work.id.clone());
    }
    let known = session.subagents.get(&work.id);
    // The call returns once the agent starts; its thread ends it.
    work.running =
        !work.failed && (running || !threads.is_empty()) && known.is_none_or(|known| known.running);
    work.agent = Some(match known.and_then(|known| known.agent.clone()) {
        Some(agent) => agent,
        None => Box::new(Subagent {
            prompt: clip(str_at(item, "prompt").trim(), 8192),
            model: clip(str_at(item, "model"), 200),
            stoppable: true,
            ..Subagent::default()
        }),
    });
    session.subagents.insert(work.id.clone(), work.clone());
    if let Some(turn) = session.active.as_mut() {
        turn.work.insert(work.id.clone(), work.clone());
    }
    emit(events, Event::Work(work)).await
}

/// A goal as one line: its state, objective and what it has taken so far.
fn goal_line(goal: &Value) -> String {
    let status = match str_at(goal, "status") {
        "active" => "Active",
        "paused" => "Paused",
        "blocked" => "Blocked",
        "usageLimited" => "Stopped at the usage limit",
        "budgetLimited" => "Stopped at its token budget",
        "complete" => "Complete",
        other => other,
    };
    let mut line = format!("Goal · {status} · {}", clip(str_at(goal, "objective"), 200));
    if let Some(tokens) = goal["tokensUsed"].as_u64().filter(|tokens| *tokens > 0) {
        line.push_str(&format!(" · {tokens} tokens"));
    }
    if let Some(seconds) = goal["timeUsedSeconds"]
        .as_u64()
        .filter(|seconds| *seconds > 0)
    {
        line.push_str(&format!(" · {}m {}s", seconds / 60, seconds % 60));
    }
    line
}

/// How much of a running command's latest output its row shows.
const LIVE_OUTPUT: usize = 4096;

/// The last whole lines of `output`, as much as a running row shows.
fn live_tail(output: &str) -> &str {
    let start = output.len().saturating_sub(LIVE_OUTPUT);
    let tail = &output[output.ceil_char_boundary(start)..];
    match (start > 0, tail.find('\n')) {
        (true, Some(line)) => &tail[line + 1..],
        _ => tail,
    }
    .trim_end()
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
        // The subagent's own items arrive on its thread, which `child` follows.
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
            None,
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
            // Granting more sandbox access lasts for the rest of the turn rather than one
            // call, so the experimental option that allows requests without asking never
            // grants it: this request has no allow-once choice.
            return register_prompt(
                turn,
                events,
                id,
                "Permissions request",
                &detail,
                labels,
                Vec::new(),
                None,
                Reply::Rpc(responses),
            )
            .await;
        }
        _ => return wire.unsupported(&id).await,
    };
    let mut labels = vec!["Deny".into()];
    let mut responses = vec![json!({"decision":"decline"})];
    // Older releases omit the decisions they take; they take all of these.
    let offers = |decision: &str| {
        params["availableDecisions"].is_null()
            || values(&params["availableDecisions"]).any(|choice| choice == decision)
    };
    if allow && !read_only && detail.len() <= MAX_DETAIL && offers("accept") {
        labels.insert(0, "Allow once".into());
        responses.insert(0, json!({"decision":"accept"}));
        // Codex stops asking about the same command or files for the rest of the session.
        if offers("acceptForSession") {
            labels.insert(1, "Allow for this session".into());
            responses.insert(1, json!({"decision":"acceptForSession"}));
        }
    }
    // "Allow once", when offered, comes first.
    let allow_once = (labels.len() > 1).then_some(0);
    register_prompt(
        turn,
        events,
        id,
        reply,
        &detail,
        labels,
        Vec::new(),
        allow_once,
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

    /// A long finished answer replaces what streamed whole, not cut to a tool's detail size.
    #[tokio::test]
    async fn a_long_answer_is_kept_whole() {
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
        session.key = "main".into();
        session.active = Some(Turn {
            remote_id: Some("t1".into()),
            ..Turn::default()
        });
        let (events, received) = async_channel::unbounded();
        let answer = "word ".repeat(10_000);
        let input = json!({"method":"item/completed","params":{"threadId":"main","turnId":"t1",
            "item":{"type":"agentMessage","id":"m1","text":answer}}});
        frame(&mut wire, &mut session, &events, &input)
            .await
            .unwrap();
        drop(events);
        let mut shown = None;
        while let Ok(event) = received.recv().await {
            if let Event::Text { text, .. } = event {
                shown = Some(text);
            }
        }
        assert_eq!(shown.as_deref(), Some(answer.as_str()));
    }

    /// A subagent that asks after its parent's turn ended gets a turn for that question.
    #[tokio::test]
    async fn a_subagents_request_after_its_parent_turn_gets_a_turn() {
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
        session.key = "main".into();
        session.active = Some(Turn {
            remote_id: Some("t1".into()),
            ..Turn::default()
        });
        let (events, received) = async_channel::unbounded();
        frame(
            &mut wire,
            &mut session,
            &events,
            &json!({"method":"item/started","params":{"threadId":"main","turnId":"t1","item":{
                "type":"subAgentActivity","id":"call_1","kind":"started","agentThreadId":"child",
                "agentPath":"/root/fixer"}}}),
        )
        .await
        .unwrap();
        // The parent's turn ends while the subagent works on.
        session.active = None;
        frame(
            &mut wire,
            &mut session,
            &events,
            &json!({"id":9,"method":"item/commandExecution/requestApproval","params":{
                "threadId":"child","turnId":"c1","itemId":"cmd","command":"cargo test"}}),
        )
        .await
        .unwrap();
        drop(events);
        let (mut began, mut prompt) = (false, false);
        while let Ok(event) = received.recv().await {
            match event {
                Event::Began { .. } => began = true,
                Event::Prompt(_) => prompt = true,
                _ => {}
            }
        }
        assert!(began && prompt, "began {began}, prompt {prompt}");
        assert!(session
            .active
            .as_ref()
            .is_some_and(|turn| turn.approvals && turn.own));
    }

    /// An agent a subagent starts registers its thread too, so its approval reaches the chat
    /// instead of being refused.
    #[tokio::test]
    async fn a_nested_agents_request_reaches_the_chat() {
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
        session.key = "main".into();
        session.active = Some(Turn {
            remote_id: Some("t1".into()),
            ..Turn::default()
        });
        let (events, received) = async_channel::unbounded();
        for input in [
            json!({"method":"item/started","params":{"threadId":"main","turnId":"t1","item":{
                "type":"subAgentActivity","id":"call_1","kind":"started","agentThreadId":"child",
                "agentPath":"/root/fixer"}}}),
            json!({"method":"item/started","params":{"threadId":"child","turnId":"c1","item":{
                "type":"subAgentActivity","id":"call_2","kind":"started",
                "agentThreadId":"grandchild","agentPath":"/root/fixer/checker"}}}),
            json!({"method":"item/started","params":{"threadId":"grandchild","turnId":"g1",
                "item":{"type":"fileChange","id":"edit","status":"inProgress",
                "changes":[{"path":"b.rs","diff":"-old\n+new"}]}}}),
            json!({"id":8,"method":"item/fileChange/requestApproval","params":{
                "threadId":"grandchild","turnId":"g1","itemId":"edit"}}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let (mut nested, mut prompt) = (None, None);
        while let Ok(event) = received.recv().await {
            match event {
                Event::Work(work) if work.id == "call_2" => nested = Some(work),
                Event::Prompt(asked) => prompt = Some(asked),
                _ => {}
            }
        }
        assert_eq!(
            nested.expect("the nested agent's row").parent.as_deref(),
            Some("call_1")
        );
        assert!(prompt.expect("the approval card").detail.contains("b.rs"));
    }

    /// A subagent's file change asks for approval through the parent's turn, which shows what
    /// it would change and lets it be allowed.
    #[tokio::test]
    async fn a_subagents_file_change_can_be_approved() {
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
        session.key = "main".into();
        session.active = Some(Turn {
            remote_id: Some("t1".into()),
            ..Turn::default()
        });
        let (events, received) = async_channel::unbounded();
        for input in [
            json!({"method":"item/started","params":{"threadId":"main","turnId":"t1","item":{
                "type":"subAgentActivity","id":"call_1","kind":"started","agentThreadId":"child",
                "agentPath":"/root/fixer"}}}),
            json!({"method":"item/started","params":{"threadId":"child","turnId":"c1","item":{
                "type":"fileChange","id":"edit","status":"inProgress",
                "changes":[{"path":"a.rs","diff":"-old\n+new"}]}}}),
            json!({"id":7,"method":"item/fileChange/requestApproval","params":{"threadId":"child",
                "turnId":"c1","itemId":"edit"}}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut prompt = None;
        while let Ok(event) = received.recv().await {
            if let Event::Prompt(asked) = event {
                prompt = Some(asked);
            }
        }
        let prompt = prompt.expect("the approval card");
        assert!(
            prompt.detail.contains("a.rs") && prompt.detail.contains("+new"),
            "{}",
            prompt.detail
        );
        assert_eq!(
            prompt.choices.first().map(String::as_str),
            Some("Allow once")
        );
    }

    /// A command approval offers to allow it for the session when Codex takes that.
    #[tokio::test]
    async fn a_command_can_be_allowed_for_the_session() {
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
        session.key = "main".into();
        let (events, received) = async_channel::unbounded();
        let ask = |id: u64, decisions: Value| {
            let mut params = json!({"threadId":"main","turnId":"t1","itemId":"exec",
                "command":"cargo test","cwd":"/w"});
            if !decisions.is_null() {
                params["availableDecisions"] = decisions;
            }
            json!({"id":id,"method":"item/commandExecution/requestApproval","params":params})
        };
        for input in [
            ask(1, Value::Null),
            ask(2, json!(["accept", "decline"])),
            ask(3, json!(["decline"])),
        ] {
            session.active = Some(Turn {
                remote_id: Some("t1".into()),
                ..Turn::default()
            });
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut choices = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Prompt(prompt) = event {
                choices.push((
                    prompt
                        .choices
                        .iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join("|"),
                    prompt.allow_once,
                ));
            }
        }
        // Allowing without asking takes "Allow once", never the whole session.
        assert_eq!(
            choices,
            [
                ("Allow once|Allow for this session|Deny".to_owned(), Some(0)),
                ("Allow once|Deny".to_owned(), Some(0)),
                ("Deny".to_owned(), None),
            ]
        );
    }

    /// An answer the agent cannot take, to a request that no longer waits or with a choice
    /// it does not have, is reported back rather than dropped, and leaves the request waiting.
    #[tokio::test]
    async fn an_answer_that_cannot_reach_the_agent_is_reported() {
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
        session.key = "main".into();
        session.active = Some(Turn {
            remote_id: Some("t1".into()),
            ..Turn::default()
        });
        let (events, received) = async_channel::unbounded();
        let ask = json!({"id":5,"method":"item/commandExecution/requestApproval","params":{
            "threadId":"main","turnId":"t1","itemId":"exec","command":"ls","cwd":"/w"}});
        frame(&mut wire, &mut session, &events, &ask).await.unwrap();
        let Event::Prompt(prompt) = received.try_recv().unwrap() else {
            panic!("no prompt");
        };
        let turn = session.active.as_mut().unwrap();
        for (id, selected) in [("gone".to_owned(), 0), (prompt.id.clone(), 9)] {
            respond(
                &mut wire,
                turn,
                &events,
                id.clone(),
                selected,
                Vec::new(),
                true,
            )
            .await
            .unwrap();
            assert!(matches!(
                received.try_recv(),
                Ok(Event::RespondFailed { id: failed, .. }) if failed == id
            ));
        }
        assert!(turn.pending.contains_key(&prompt.id));
    }

    /// More sandbox access lasts for the rest of the turn, so it is never offered as the
    /// choice that the experimental option takes without asking.
    #[tokio::test]
    async fn more_sandbox_access_is_never_an_allow_once_choice() {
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
        session.key = "main".into();
        session.active = Some(Turn {
            remote_id: Some("t1".into()),
            ..Turn::default()
        });
        let (events, received) = async_channel::unbounded();
        let request = json!({"id":4,"method":"item/permissions/requestApproval","params":{
            "threadId":"main","turnId":"t1","itemId":"perm",
            "permissions":{"network":{"enabled":true}}}});
        frame(&mut wire, &mut session, &events, &request)
            .await
            .unwrap();
        drop(events);
        let mut prompts = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Prompt(prompt) = event {
                prompts.push(prompt);
            }
        }
        let [prompt] = prompts.as_slice() else {
            panic!("one permissions card: {prompts:?}");
        };
        assert_eq!(prompt.choices, ["Allow for this turn", "Deny"]);
        assert_eq!(prompt.allow_once, None);
    }

    /// A goal command answers with the goal, and the turns Codex begins toward it show as its
    /// own turns.
    #[tokio::test]
    async fn a_goal_is_set_and_codex_works_toward_it_in_turns_of_its_own() {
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
        session.key = "main".into();
        session.active = Some(Turn {
            request: Some(5),
            goal: true,
            ..Turn::default()
        });
        let (events, received) = async_channel::unbounded();
        let goal = json!({"threadId":"main","objective":"Ship the parser","status":"active",
            "createdAt":1,"updatedAt":1,"timeUsedSeconds":0,"tokensUsed":0});
        for input in [
            json!({"id":5,"result":{"goal":goal}}),
            json!({"method":"turn/started","params":{"threadId":"main","turn":{"id":"auto1"}}}),
            json!({"method":"thread/goal/updated","params":{"threadId":"main","turnId":"auto1",
                "goal":{"objective":"Ship the parser","status":"complete","tokensUsed":1200,
                "timeUsedSeconds":75}}}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        assert!(session
            .active
            .as_ref()
            .is_some_and(|turn| turn.own && turn.remote_id.as_deref() == Some("auto1")));
        drop(events);
        let mut seen = Vec::new();
        while let Ok(event) = received.recv().await {
            match event {
                Event::Text { text, .. } => seen.push(format!("text {text}")),
                Event::Finished { status, .. } => seen.push(format!("finished {status}")),
                Event::Began { message } => seen.push(format!("began {}", message.text)),
                Event::Notice(notice) => seen.push(format!("notice {notice}")),
                _ => {}
            }
        }
        assert_eq!(
            seen,
            [
                "text Goal · Active · Ship the parser",
                "finished Completed",
                "began Codex continues toward the goal: Ship the parser",
                "notice Goal · Complete · Ship the parser · 1200 tokens · 1m 15s",
            ]
        );
    }

    /// A running command's output shows in its row as it comes, before the command ends.
    #[tokio::test]
    async fn a_running_command_shows_its_output_as_it_comes() {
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
        session.key = "main".into();
        session.active = Some(Turn {
            remote_id: Some("t1".into()),
            ..Turn::default()
        });
        let (events, received) = async_channel::unbounded();
        let delta = |text: &str| {
            json!({"method":"item/commandExecution/outputDelta","params":{"threadId":"main",
                "turnId":"t1","itemId":"exec","delta":text}})
        };
        for input in [
            // Output for a command not started is left alone.
            json!({"method":"item/commandExecution/outputDelta","params":{"threadId":"main",
                "turnId":"t1","itemId":"other","delta":"stray"}}),
            json!({"method":"item/started","params":{"threadId":"main","turnId":"t1","item":{
                "type":"commandExecution","id":"exec","command":"cargo build","cwd":"/w",
                "status":"inProgress"}}}),
            delta("Compiling a\n"),
            // Within a quarter second the row waits; the next update shows both.
            delta("Compiling b\n"),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        frame(&mut wire, &mut session, &events, &delta("Finished\n"))
            .await
            .unwrap();
        drop(events);
        let mut shown = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Output(work) = event {
                assert_eq!(work.id, "exec");
                assert!(work.running);
                shown.push(work.detail);
            }
        }
        assert_eq!(shown.len(), 2, "{shown:?}");
        assert!(shown[0].ends_with("cargo build\nCompiling a"), "{shown:?}");
        assert!(shown[1].ends_with("Compiling a\nCompiling b\nFinished"));
        assert!(!shown.iter().any(|detail| detail.contains("stray")));
    }

    #[test]
    fn a_long_output_shows_its_last_whole_lines() {
        let output = format!("{}\nlast line", "x".repeat(LIVE_OUTPUT));
        assert_eq!(live_tail(&output), "last line");
        assert_eq!(live_tail("short\n"), "short");
    }

    /// A request Codex retries shows until Codex goes on, and a compaction of its own shows.
    #[tokio::test]
    async fn a_retried_request_and_an_automatic_compaction_show_in_the_turn() {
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
        session.key = "main".into();
        session.active = Some(Turn {
            remote_id: Some("t1".into()),
            ..Turn::default()
        });
        let (events, received) = async_channel::unbounded();
        for input in [
            json!({"method":"error","params":{"threadId":"main","turnId":"t1","willRetry":true,
                "error":{"message":"stream disconnected before completion"}}}),
            json!({"method":"error","params":{"threadId":"main","turnId":"t1","willRetry":true,
                "error":{"message":"stream disconnected before completion"}}}),
            json!({"method":"thread/compacted","params":{"threadId":"main","turnId":"t1"}}),
            json!({"method":"item/agentMessage/delta","params":{"threadId":"main","turnId":"t1",
                "itemId":"m1","delta":"Done."}}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut rows = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Work(work) = event {
                rows.push((work.id, work.title, work.running));
            }
        }
        // One retry row, updated in place, then ended when Codex went on.
        let retries: Vec<_> = rows
            .iter()
            .filter(|row| row.0.starts_with("retry:"))
            .collect();
        assert_eq!(retries.len(), 3, "{rows:?}");
        assert!(retries.iter().all(|row| row.0 == retries[0].0));
        assert!(retries[0].2 && retries[0].1.starts_with("Retrying the request · stream"));
        assert!(!retries[2].2 && retries[2].1.starts_with("Retried the request"));
        assert!(rows
            .iter()
            .any(|row| row.1 == "Compacted context · automatic" && !row.2));
    }

    /// The frame order Codex 0.172 sends for one subagent: its start and end on the parent's
    /// thread, its own work on a thread of its own.
    #[tokio::test]
    async fn a_subagent_thread_reports_into_the_row_that_started_it() {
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
        session.key = "main".into();
        session.active = Some(Turn {
            remote_id: Some("t1".into()),
            ..Turn::default()
        });
        let (events, received) = async_channel::unbounded();
        let on = |thread: &str, method: &str, params: Value| {
            let mut params = params;
            params["threadId"] = json!(thread);
            json!({"method":method,"params":params})
        };
        for input in [
            on(
                "main",
                "item/started",
                json!({"turnId":"t1","item":{"type":"subAgentActivity","id":"call_1",
                "kind":"started","agentThreadId":"child","agentPath":"/root/read_file","model":"gpt-6.2-sol"}}),
            ),
            on(
                "main",
                "item/completed",
                json!({"turnId":"t1","item":{"type":"subAgentActivity","id":"call_1",
                "kind":"started","agentThreadId":"child","agentPath":"/root/read_file"}}),
            ),
            on(
                "child",
                "turn/started",
                json!({"turn":{"id":"c1","rootTurnId":"t1"}}),
            ),
            on(
                "child",
                "item/completed",
                json!({"turnId":"c1","item":{"type":"agentMessage","id":"m1",
                "text":"I'll read a.txt.","phase":"commentary"}}),
            ),
            on(
                "child",
                "item/started",
                json!({"turnId":"c1","item":{"type":"commandExecution","id":"exec",
                "command":"cat a.txt","status":"inProgress"}}),
            ),
            json!({"id":7,"method":"item/commandExecution/requestApproval","params":{"threadId":"child",
                "turnId":"c1","itemId":"exec","command":"cat a.txt","cwd":"/w"}}),
            on(
                "child",
                "item/completed",
                json!({"turnId":"c1","item":{"type":"commandExecution","id":"exec",
                "command":"cat a.txt","status":"completed","exitCode":0,"aggregatedOutput":"hello\n"}}),
            ),
            on(
                "child",
                "thread/tokenUsage/updated",
                json!({"turnId":"c1","tokenUsage":{"total":{"totalTokens":71590},
                "last":{"totalTokens":35833},"modelContextWindow":272000}}),
            ),
            on(
                "child",
                "item/completed",
                json!({"turnId":"c1","item":{"type":"agentMessage","id":"m2",
                "text":"a.txt contains hello.","phase":"final_answer"}}),
            ),
            on(
                "main",
                "item/started",
                json!({"turnId":"t1","item":{"type":"subAgentActivity","id":"done_1",
                "kind":"completed","agentThreadId":"child","agentPath":"/root/read_file"}}),
            ),
            on(
                "child",
                "turn/completed",
                json!({"turn":{"id":"c1","status":"completed","durationMs":5371}}),
            ),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let (mut latest, mut said, mut asked, mut usage) =
            (HashMap::new(), Vec::new(), Vec::new(), 0);
        while let Ok(event) = received.recv().await {
            match event {
                Event::Work(work) => {
                    latest.insert(work.id.clone(), work);
                }
                Event::Text { text, parent, .. } => said.push((text, parent)),
                Event::Prompt(prompt) => asked.push(prompt.title),
                Event::Usage { .. } => usage += 1,
                _ => {}
            }
        }
        let row = &latest["call_1"];
        let agent = row.agent.as_ref().unwrap();
        assert_eq!(row.title, "Agent · read file");
        assert!(!row.running && !row.failed && !agent.stopped);
        assert_eq!(agent.report, "a.txt contains hello.");
        assert_eq!(
            (agent.tokens, agent.tool_uses, agent.duration_ms),
            (71590, 1, 5371)
        );
        assert_eq!(agent.model, "gpt-6.2-sol");
        assert_eq!(latest["exec"].parent.as_deref(), Some("call_1"));
        assert!(!latest["exec"].running);
        let parent = Some("call_1".to_owned());
        assert_eq!(
            said,
            [
                ("I'll read a.txt.".to_owned(), parent.clone()),
                ("a.txt contains hello.".to_owned(), parent)
            ]
        );
        // The agent's approval reaches the user; its context use is not the chat's.
        assert_eq!(asked, ["Allow command"]);
        assert_eq!(usage, 0);
        assert!(!latest.contains_key("done_1"));
    }

    /// A subagent stops through its own turn; more input from its parent does not end it.
    #[tokio::test]
    async fn a_subagent_stops_through_its_own_turn() {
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
        session.key = "main".into();
        session.active = Some(Turn {
            remote_id: Some("t1".into()),
            ..Turn::default()
        });
        let (events, received) = async_channel::unbounded();
        let on = |thread: &str, method: &str, params: Value| {
            let mut params = params;
            params["threadId"] = json!(thread);
            json!({"method":method,"params":params})
        };
        let activity = |kind: &str| {
            on(
                "main",
                "item/started",
                json!({"turnId":"t1","item":{"type":"subAgentActivity",
                "id":format!("{kind}_1"),"kind":kind,"agentThreadId":"child","agentPath":"/root/sleeper"}}),
            )
        };
        for input in [
            on(
                "main",
                "item/started",
                json!({"turnId":"t1","item":{"type":"subAgentActivity","id":"call_1",
                "kind":"started","agentThreadId":"child","agentPath":"/root/sleeper"}}),
            ),
            on("child", "turn/started", json!({"turn":{"id":"c1"}})),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        assert_eq!(
            session.agent_turns.get("call_1"),
            Some(&("child".to_owned(), "c1".to_owned()))
        );
        for input in [
            on(
                "child",
                "turn/completed",
                json!({"turn":{"id":"c1","status":"interrupted","durationMs":2000}}),
            ),
            activity("interacted"),
            on("child", "turn/started", json!({"turn":{"id":"c2"}})),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        assert_eq!(
            session.agent_turns.get("call_1"),
            Some(&("child".to_owned(), "c2".to_owned()))
        );
        for input in [
            on(
                "child",
                "turn/completed",
                json!({"turn":{"id":"c2","status":"completed","durationMs":1000}}),
            ),
            activity("completed"),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        assert!(session.agent_turns.is_empty());
        assert!(!stop_agent(&mut wire, &session, "call_1").await.unwrap());
        drop(events);
        let mut states = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Work(work) = event {
                let agent = work.agent.unwrap();
                states.push((work.running, agent.stopped, agent.stoppable));
            }
        }
        // Started, its first turn stopped, a second turn, then done.
        assert_eq!(
            states,
            [
                (true, false, true),
                (true, false, true),
                (false, true, true),
                (true, false, true),
                (false, false, true),
                (false, false, true),
            ]
        );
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
            false,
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
