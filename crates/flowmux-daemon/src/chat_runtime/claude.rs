// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

pub(super) const ARGS: &[&str] = &[
    "--print",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--permission-prompt-tool",
    "stdio",
    "--permission-mode",
    "plan",
    "--allow-dangerously-skip-permissions",
    // Echoes each message the user sends with the ID a file rewind takes.
    "--replay-user-messages",
];

/// Asks for summaries of Claude's thinking, which Claude Code otherwise sends empty.
pub(super) const THINKING: &[&str] = &["--thinking-display", "summarized"];

async fn control(wire: &mut Wire, request: Value) -> Result<Value> {
    let id = wire.id().to_string();
    wire.write(json!({"type":"control_request","request_id":id,"request":request}))
        .await?;
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(frame) = wire.read_frame().await? {
            let response = &frame["response"];
            if frame["type"] == "control_response" && response["request_id"] == id {
                if response["subtype"] == "success" {
                    return Ok(response["response"].clone());
                }
                bail!(
                    "{}",
                    response["error"]
                        .as_str()
                        .unwrap_or("Claude rejected the change.")
                );
            }
            // A tool approval or question, such as a background agent's, waits for the session
            // to show it once this returns; other requests cannot be served meanwhile.
            if frame["type"] == "control_request" && frame["request"]["subtype"] != "can_use_tool" {
                reject(wire, &frame["request_id"]).await?;
            } else if frame["type"] != "control_response" {
                // Such as a background agent's end; the session handles it once this returns.
                wire.deferred.push_back(frame);
            }
        }
        bail!("Claude ended before applying the request.")
    })
    .await
    .context("Claude did not respond")?
}

pub(super) async fn boot(wire: &mut Wire, session: &mut Session) -> Result<()> {
    let result = control(wire, json!({"subtype":"initialize","hooks":{}})).await?;
    session.catalog.images = true;
    session.catalog.commands = values(&result["commands"])
        .filter_map(|command| {
            let mut entry = SlashCommand::new(
                command["name"].as_str()?,
                str_at(command, "description"),
                str_at(command, "argumentHint"),
            );
            // Skills, plugins and project commands are not built in.
            entry.skill = command["builtin"] != true;
            Some(entry)
        })
        .take(MAX_COMMANDS)
        .collect();
    session.catalog.models.choices = values(&result["models"])
        .filter_map(|model| {
            let id = model["value"].as_str()?;
            Some(Choice::new(
                id,
                model["displayName"].as_str().unwrap_or(id),
                str_at(model, "description"),
            ))
        })
        .collect();
    session.catalog.models.current = session
        .catalog
        .models
        .choices
        .iter()
        .find(|choice| choice.id == "default")
        .map(|choice| choice.id.clone());
    for model in values(&result["models"]) {
        let levels: Vec<_> = values(&model["supportedEffortLevels"])
            .filter_map(Value::as_str)
            .map(|level| Choice::new(level, level, ""))
            .collect();
        if let (Some(id), false) = (model["value"].as_str(), levels.is_empty()) {
            session.catalog.model_efforts.insert(
                id.into(),
                Menu {
                    choices: levels,
                    current: None,
                },
            );
        }
    }
    // Effort is the session's, whatever the model; Claude reports the level it applies.
    if !session.catalog.model_efforts.is_empty() {
        match tokio::time::timeout(
            Duration::from_secs(3),
            control(wire, json!({"subtype":"get_settings"})),
        )
        .await
        {
            Ok(Ok(settings)) => {
                session.effort = settings["applied"]["effort"].as_str().map(str::to_owned);
                for menu in session.catalog.model_efforts.values_mut() {
                    menu.current.clone_from(&session.effort);
                }
            }
            // Without its settings no level could be confirmed; effort stays Claude's own.
            _ => session.catalog.model_efforts.clear(),
        }
    }
    session.catalog.access = Menu {
        current: Some("default".into()),
        choices: vec![
            Choice::new(
                "default",
                "Ask",
                "Use Claude's permission rules and ask for tools that require approval.",
            ),
            Choice::new("plan", "Plan", "Explore files and prepare a plan."),
            Choice::new(
                "acceptEdits",
                "Accept edits",
                "Allow file edits under Claude's rules. Other tools may ask.",
            ),
            Choice::new(
                "bypassPermissions",
                "Full Access",
                "Bypass Claude permission prompts for this session.",
            ),
        ],
    };
    // The context so far and the model's window, before the first turn. A Claude Code
    // without this request answers an error, or nothing.
    if let Ok(Ok(usage)) = tokio::time::timeout(
        Duration::from_secs(3),
        control(wire, json!({"subtype":"get_context_usage"})),
    )
    .await
    {
        context_usage(session, &usage);
    }
    Ok(())
}

/// Request ID of the context use asked for after each turn.
const CONTEXT_REQUEST: &str = "flowmux-context";

fn context_usage(session: &mut Session, usage: &Value) {
    if let (Some(used), Some(window)) = (usage["totalTokens"].as_u64(), usage["maxTokens"].as_u64())
    {
        session.context_used = used;
        session.context_window = Some(window);
    }
}

pub(super) async fn send(
    wire: &mut Wire,
    session: &mut Session,
    text: &str,
    settings: &Settings,
    paths: &[PathBuf],
) -> Result<()> {
    let content = content(text, paths).await?;
    if let Some(model) = settings
        .model
        .as_ref()
        .filter(|model| Some(*model) != session.catalog.models.current.as_ref())
    {
        control(wire, json!({"subtype":"set_model","model":model})).await?;
        session.catalog.models.current = Some(model.clone());
    }
    if let Some(effort) = settings
        .effort
        .as_ref()
        .filter(|effort| Some(*effort) != session.effort.as_ref())
    {
        control(
            wire,
            json!({"subtype":"apply_flag_settings","settings":{"effortLevel":effort}}),
        )
        .await?;
        // Claude answers success even for a level it does not apply.
        let applied = control(wire, json!({"subtype":"get_settings"})).await?;
        if applied["applied"]["effort"].as_str() != Some(effort) {
            bail!("Claude did not apply the selected reasoning effort.");
        }
        session.effort = Some(effort.clone());
    }
    let mode = settings.access.as_deref().unwrap_or("default");
    let applied = control(wire, json!({"subtype":"set_permission_mode","mode":mode})).await?;
    let reported = str_at(&applied, "mode");
    if !reported.is_empty() && reported != mode && !(mode == "default" && reported == "manual") {
        bail!("Claude did not apply the selected permission mode.");
    }
    session.catalog.access.current = Some(mode.into());
    // A background event may have opened a turn while the settings request was in flight.
    if wire.deferred.iter().any(turn_init) {
        bail!("{OWN_TURN_REFUSAL}");
    }
    // Claude reads finished background agents along with this message and may answer
    // them in a turn of their own.
    session.expect_more = !std::mem::take(&mut session.notified).is_empty();
    write_user(wire, session, content).await
}

/// Adds a message to the running turn. Claude reads it at its next step and answers it in
/// the same turn.
pub(super) async fn steer(
    wire: &mut Wire,
    session: &Session,
    text: &str,
    paths: &[PathBuf],
) -> Result<()> {
    let content = content(text, paths).await?;
    write_user(wire, session, content).await
}

async fn content(text: &str, paths: &[PathBuf]) -> Result<Vec<Value>> {
    let mut content = Vec::new();
    if !text.trim().is_empty() || paths.is_empty() {
        content.push(json!({"type":"text","text":text}));
    }
    for path in paths {
        let data = images::encode_input(path).await?;
        content.push(
            json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":data}}),
        );
    }
    Ok(content)
}

async fn write_user(wire: &mut Wire, session: &Session, content: Vec<Value>) -> Result<()> {
    wire.write(
        json!({"type":"user","message":{"role":"user","content":content},
        "parent_tool_use_id":null,"session_id":session.key}),
    )
    .await
}

pub(super) async fn interrupt(wire: &mut Wire) -> Result<()> {
    let id = wire.id().to_string();
    wire.write(json!({"type":"control_request","request_id":id,"request":{"subtype":"interrupt"}}))
        .await
}

/// Restores the files Claude changed since the user's message `message`.
pub(super) async fn rewind_files(wire: &mut Wire, message: &str) -> Result<()> {
    let result = control(
        wire,
        json!({"subtype":"rewind_files","user_message_id":message,"dry_run":false}),
    )
    .await?;
    match result["canRewind"].as_bool() {
        Some(false) => bail!(
            "{}",
            result["error"]
                .as_str()
                .unwrap_or("Claude has no saved copy of these files.")
        ),
        _ => Ok(()),
    }
}

/// Asks Claude to stop the agent that tool call `id` started; false when it no longer runs.
pub(super) async fn stop_agent(wire: &mut Wire, session: &Session, id: &str) -> Result<bool> {
    let shell = session.shells.get(id).map(|shell| &shell.task);
    let Some(task) = session
        .agent_tasks
        .get(id)
        .or(shell)
        .filter(|task| !task.is_empty())
    else {
        return Ok(false);
    };
    let request = wire.id().to_string();
    wire.write(json!({"type":"control_request","request_id":request,
        "request":{"subtype":"stop_task","task_id":task}}))
        .await?;
    Ok(true)
}

async fn reject(wire: &mut Wire, id: &Value) -> Result<()> {
    wire.write(json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"Request unavailable in Flowmux Chat"}})).await
}

fn turn_init(frame: &Value) -> bool {
    frame["type"] == "system" && frame["subtype"] == "init" && frame["parent_tool_use_id"].is_null()
}

pub(super) async fn frame(
    wire: &mut Wire,
    session: &mut Session,
    events: &Sender<Event>,
    frame: &Value,
) -> Result<()> {
    let kind = str_at(frame, "type");
    if let Some(id) = frame["session_id"].as_str() {
        session.key = id.into();
    }
    // The echo of a message the user sent; its ID marks where a rewind of files begins.
    if kind == "user" && frame["isReplay"] == true && frame["parent_tool_use_id"].is_null() {
        if let Some(id) = frame["uuid"].as_str() {
            return emit(events, Event::Started(id.into())).await;
        }
        return Ok(());
    }
    if kind == "rate_limit_event" {
        let info = &frame["rate_limit_info"];
        let limit = Event::Limit {
            reached: info["status"] == "rejected",
            // A fraction of the limit, or a percentage.
            used_percent: info["utilization"].as_f64().map(|used| {
                let percent = if used <= 1.0 { used * 100.0 } else { used };
                percent.clamp(0.0, 100.0).round() as u8
            }),
            resets_at: reset_seconds(&info["resetsAt"]),
        };
        return emit(events, limit).await;
    }
    // Context use of the main conversation; subagents run in their own context.
    if kind == "stream_event" && frame["parent_tool_use_id"].is_null() {
        let event = &frame["event"];
        match str_at(event, "type") {
            "message_start" => context_used(session, events, &event["message"]["usage"]).await?,
            "message_delta" => context_used(session, events, &event["usage"]).await?,
            _ => {}
        }
    } else if kind == "control_response" && frame["response"]["request_id"] == CONTEXT_REQUEST {
        if frame["response"]["subtype"] == "success" {
            context_usage(session, &frame["response"]["response"]);
            context_changed(session, events).await?;
        }
        return Ok(());
    } else if kind == "result" {
        // The window of the model now in use, which a model change may have changed.
        // Best effort: a closed agent shows when its output ends.
        let _ = wire.write(json!({"type":"control_request","request_id":CONTEXT_REQUEST,"request":{"subtype":"get_context_usage"}}))
            .await;
        // ponytail: without that answer, the largest window stands for the main model; a
        // subagent on a larger model than the conversation's would overstate it.
        let window = frame["modelUsage"]
            .as_object()
            .into_iter()
            .flat_map(|models| models.values())
            .filter_map(|model| model["contextWindow"].as_u64())
            .max();
        if session.context_window.is_none() && window.is_some() {
            session.context_window = window;
            context_changed(session, events).await?;
        }
    }
    // Background subagents keep running after the turn that started them ends.
    if kind == "system" {
        return task(session, events, frame).await;
    }
    if matches!(kind, "assistant" | "stream_event" | "result")
        && frame["parent_tool_use_id"].is_null()
    {
        if let Some(turn) = session.active.as_mut() {
            retried(turn, events).await?;
        }
    }
    if let Some(parent) = frame["parent_tool_use_id"].as_str() {
        if kind != "result" {
            return subagent(session, events, parent, kind, frame).await;
        }
    }
    // A subagent asks with the ID of its own tool call.
    let asking = (kind == "control_request")
        .then(|| frame["request"]["tool_use_id"].as_str())
        .flatten()
        .and_then(|id| session.subagents.get(id)?.parent.as_ref())
        .and_then(|agent| session.subagents.get(agent))
        .map(|agent| agent.title.clone());
    if session.active.is_none() && frame["request"]["subtype"] == "can_use_tool" {
        // A background agent asks after the turn that started it ended.
        if let Some(agent) = &asking {
            session.active = Some(Turn {
                own: true,
                approvals: true,
                ..Turn::default()
            });
            emit(
                events,
                Event::Began {
                    message: Message {
                        text: format!("Background agent needs approval · {}", agent_name(agent)),
                        images: Vec::new(),
                    },
                },
            )
            .await?;
        }
    }
    let Some(turn) = session.active.as_mut() else {
        if kind == "control_request" {
            reject(wire, &frame["request_id"]).await?;
        }
        return Ok(());
    };
    if kind == "control_request" {
        let request = &frame["request"];
        if request["subtype"] != "can_use_tool" {
            return reject(wire, &frame["request_id"]).await;
        }
        let name = str_at(request, "tool_name");
        let input = request["input"].clone();
        let description = input.to_string();
        if name.is_empty() || description.len() > MAX_DETAIL {
            return reject(wire, &frame["request_id"]).await;
        }
        let from = asking
            .as_ref()
            .map_or_else(String::new, |agent| format!(" · {agent}"));
        // Claude asks the user through these tools; the answer is the tool's result.
        if name == "AskUserQuestion" {
            let questions: Vec<_> = values(&input["questions"])
                .take(12)
                .map(|question| Question {
                    id: str_at(question, "question").into(),
                    title: clip(str_at(question, "question"), 1024),
                    options: values(&question["options"])
                        .map(|option| str_at(option, "label").to_owned())
                        .collect(),
                    secret: false,
                    descriptions: values(&question["options"])
                        .map(|option| str_at(option, "description").to_owned())
                        .collect(),
                    multiple: question["multiSelect"] == true,
                })
                .collect();
            if !questions.is_empty() {
                let keys = questions
                    .iter()
                    .map(|question| question.id.clone())
                    .collect();
                return register_prompt(
                    turn,
                    events,
                    frame["request_id"].clone(),
                    &format!("Question from Claude{from}"),
                    "",
                    vec!["Answer".into(), SKIP.into()],
                    questions,
                    None,
                    Reply::ClaudeQuestions(input, keys),
                )
                .await;
            }
        }
        if name == "ExitPlanMode" {
            let labels: Vec<String> = vec!["Approve plan".into(), "Keep planning".into()];
            // The plan is Markdown, shown as Claude wrote it.
            let prompt = Prompt {
                id: frame["request_id"].to_string(),
                title: format!("Approve Claude's plan?{from}"),
                detail: clip(str_at(&input, "plan"), MAX_DETAIL),
                choices: labels.clone(),
                questions: Vec::new(),
                markdown: true,
                allow_once: None,
                allow_marked: true,
            };
            let wire_id = frame["request_id"].clone();
            return register(
                turn,
                events,
                wire_id,
                prompt,
                labels,
                Reply::Claude(input, None),
            )
            .await;
        }
        let title = format!("Allow {name}{from}");
        // Claude offers rules, such as allowing this command in the project, to stop asking.
        let rules = request
            .get("permission_suggestions")
            .filter(|rules| rules.as_array().is_some_and(|rules| !rules.is_empty()))
            .cloned();
        let mut choices = vec!["Allow once".to_owned()];
        if rules.is_some() {
            choices.push(ALWAYS_ALLOW.into());
        }
        choices.push("Deny".into());
        let detail = approval_detail(name, &input, request);
        return register_prompt(
            turn,
            events,
            frame["request_id"].clone(),
            &title,
            &detail,
            choices,
            Vec::new(),
            Some(0),
            Reply::Claude(input, rules),
        )
        .await;
    }
    match kind {
        "stream_event" => {
            let event = &frame["event"];
            match str_at(event, "type") {
                "message_start" => turn.message_id = str_at(&event["message"], "id").into(),
                "content_block_start" => turn.block_index = event["index"].as_u64().unwrap_or(0),
                "content_block_delta" if spoken(&event["delta"]).is_some() => {
                    let (kind, text) = spoken(&event["delta"]).unwrap();
                    emit(
                        events,
                        Event::Text {
                            id: format!("{}:{}", turn.message_id, event["index"]),
                            kind,
                            text: clip(text, MAX_DETAIL),
                            append: true,
                            parent: None,
                        },
                    )
                    .await?;
                }
                _ => {}
            }
        }
        "assistant" => {
            let message = &frame["message"];
            if let Some(uuid) = frame["uuid"]
                .as_str()
                .filter(|_| frame["parent_tool_use_id"].is_null())
            {
                turn.checkpoint = Some(uuid.into());
            }
            // Claude Code repeats each streamed block alone; its stream index
            // counts thinking blocks, so a text block after thinking is index 1.
            let blocks = values(&message["content"]).count();
            let first = if blocks == 1 && str_at(message, "id") == turn.message_id {
                turn.block_index as usize
            } else {
                0
            };
            for (index, block) in values(&message["content"]).enumerate() {
                let index = first + index;
                match str_at(block, "type") {
                    "text" | "thinking" if spoken(block).is_some() => {
                        let (kind, text) = spoken(block).unwrap();
                        emit(
                            events,
                            Event::Text {
                                id: format!("{}:{index}", str_at(message, "id")),
                                kind,
                                text: clip(text, MAX_ANSWER),
                                append: false,
                                parent: None,
                            },
                        )
                        .await?
                    }
                    // Claude's to-do list is the turn's plan, updated in place.
                    "tool_use" if str_at(block, "name") == "TodoWrite" => {
                        emit(events, Event::Work(todo_plan(&block["input"]))).await?;
                    }
                    "tool_use" => {
                        let work = tool_work(block, None);
                        if is_agent(block) {
                            session.subagents.insert(work.id.clone(), work.clone());
                        }
                        turn.work.insert(work.id.clone(), work.clone());
                        emit(events, Event::Work(work)).await?;
                    }
                    _ => {}
                }
            }
        }
        "user" => {
            for block in
                values(&frame["message"]["content"]).filter(|block| block["type"] == "tool_result")
            {
                let id = str_at(block, "tool_use_id");
                // A background agent's result only says it launched; its notification ends it.
                if session.background.contains(id) {
                    continue;
                }
                // A background shell's result says where its output goes; the row runs on
                // until the shell ends.
                if let (Some(shell), Some(work)) =
                    (session.shells.get_mut(id), turn.work.get_mut(id))
                {
                    tool_result(work, block);
                    work.running = true;
                    shell.output = output_file(&work.detail);
                    shell.work = work.clone();
                    emit(events, Event::Work(work.clone())).await?;
                    continue;
                }
                let Some(work) = turn.work.get_mut(id) else {
                    continue;
                };
                if work.agent.is_some() {
                    agent_result(work, block, &frame["tool_use_result"]);
                } else {
                    tool_result(work, block);
                }
                let title = work.title.clone();
                emit(events, Event::Work(work.clone())).await?;
                forget(&mut session.subagents, id);
                session.agent_tasks.remove(id);
                let content = &block["content"];
                // A read image or a screenshot comes back as base64 image blocks.
                for (index, image) in values(content)
                    .filter(|item| item["type"] == "image" && item["source"]["type"] == "base64")
                    .enumerate()
                {
                    let source = &image["source"];
                    if let Some(path) =
                        images::save(turn, str_at(source, "data"), str_at(source, "media_type"))
                    {
                        images::show(turn, events, format!("image:{id}:{index}"), &title, &path)
                            .await?;
                    }
                }
            }
        }
        "result" => {
            let status = if turn.stop {
                "Stopped"
            } else if frame["is_error"] == true {
                "Failed"
            } else {
                "Completed"
            };
            let detail = (status == "Failed").then(|| {
                let errors = values(&frame["errors"])
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                clip(
                    if errors.is_empty() {
                        str_at(frame, "result")
                    } else {
                        &errors
                    },
                    2048,
                )
            });
            let usage = &frame["usage"];
            let count = |key: &str| usage[key].as_u64().unwrap_or(0);
            let input = count("input_tokens")
                + count("cache_creation_input_tokens")
                + count("cache_read_input_tokens");
            let output = count("output_tokens");
            let cost = frame["total_cost_usd"].as_f64().map(|total| {
                let turn = (total - session.cost_total).max(0.0);
                session.cost_total = total;
                turn
            });
            if input + output > 0 {
                emit(
                    events,
                    Event::Spent {
                        input,
                        output,
                        cost,
                    },
                )
                .await?;
            }
            if let Some(checkpoint) = turn.checkpoint.take() {
                emit(events, Event::Checkpoint(checkpoint)).await?;
            }
            settle(session, events, status, detail).await?;
        }
        "control_response" if turn.stop && frame["response"]["subtype"] == "error" => {
            turn.stop = false;
            turn.stop_deadline = None;
            emit(
                events,
                Event::StopFailed("Could not stop the Claude turn.".into()),
            )
            .await?;
        }
        _ => {}
    }
    Ok(())
}

/// A streamed delta's or a final block's words: the answer, or Claude's thinking shown as its
/// reasoning. Thinking that Claude keeps hidden arrives empty and shows nothing.
fn spoken(part: &Value) -> Option<(TextKind, &str)> {
    let (kind, key) = match str_at(part, "type") {
        "text" | "text_delta" => (TextKind::Answer, "text"),
        "thinking" | "thinking_delta" => (TextKind::Reasoning, "thinking"),
        _ => return None,
    };
    let text = str_at(part, key);
    (kind == TextKind::Answer || !text.is_empty()).then_some((kind, text))
}

fn is_agent(block: &Value) -> bool {
    matches!(str_at(block, "name"), "Agent" | "Task")
}

/// The turn's plan from TodoWrite's list, marked as Codex's plan is.
fn todo_plan(input: &Value) -> Work {
    let detail = values(&input["todos"])
        .map(|todo| {
            let mark = match str_at(todo, "status") {
                "completed" => "✓",
                "in_progress" => "→",
                _ => "○",
            };
            format!("{mark} {}", str_at(todo, "content"))
        })
        .collect::<Vec<_>>()
        .join("\n");
    Work {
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
    }
}

/// What a permission request asks, as a person reads it: the command, the file and its
/// change, or the address, then why Claude asks and what it needs access to.
fn approval_detail(tool: &str, input: &Value, request: &Value) -> String {
    let mut parts = Vec::new();
    let text = |key: &str| input[key].as_str().filter(|value| !value.trim().is_empty());
    match tool {
        "Bash" => {
            if let Some(about) = text("description") {
                parts.push(about.to_owned());
            }
            if let Some(command) = text("command") {
                parts.push(format!("$ {command}"));
            }
        }
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            if let Some(path) = text("file_path").or_else(|| text("notebook_path")) {
                parts.push(path.to_owned());
            }
            let diff = edit_diff(tool, input);
            if !diff.trim().is_empty() {
                parts.push(diff.trim_end().to_owned());
            }
        }
        "WebFetch" => parts.extend(
            text("url")
                .into_iter()
                .chain(text("prompt"))
                .map(str::to_owned),
        ),
        "WebSearch" => parts.extend(text("query").map(str::to_owned)),
        "Read" | "Glob" | "Grep" => parts.extend(
            ["pattern", "file_path", "path"]
                .iter()
                .filter_map(|key| text(key))
                .map(str::to_owned),
        ),
        _ => {}
    }
    if parts.is_empty() {
        parts.push(serde_json::to_string_pretty(input).unwrap_or_else(|_| input.to_string()));
    }
    if let Some(reason) = request["decision_reason"]
        .as_str()
        .filter(|reason| !reason.is_empty())
    {
        parts.push(format!("Reason: {reason}"));
    }
    if let Some(path) = request["blocked_path"]
        .as_str()
        .filter(|path| !path.is_empty())
    {
        parts.push(format!("Needs access to: {path}"));
    }
    parts.join("\n\n")
}

/// The lines an Edit, MultiEdit or Write call takes out and puts in, as a diff. Each compares
/// with the file as it is before the call runs, when it can be read, so the diff keeps the
/// lines around a change and a deletion can be undone where it was.
fn edit_diff(tool: &str, input: &Value) -> String {
    let edits: Vec<&Value> = match tool {
        "Edit" => vec![input],
        "MultiEdit" => values(&input["edits"]).collect(),
        _ => Vec::new(),
    };
    match tool {
        "Edit" | "MultiEdit" => {
            let edited = existing_text(str_at(input, "file_path")).and_then(|before| {
                let after = edits.iter().try_fold(before.clone(), |text, edit| {
                    let (old, new) = (str_at(edit, "old_string"), str_at(edit, "new_string"));
                    (!old.is_empty() && text.contains(old)).then(|| {
                        if edit["replace_all"].as_bool() == Some(true) {
                            text.replace(old, new)
                        } else {
                            text.replacen(old, new, 1)
                        }
                    })
                })?;
                Some((before, after))
            });
            match edited {
                Some((before, after)) => super::file_diff(&before, &after),
                // Without the file, the call's own strings show what it changes; they can be
                // parts of lines, and their hunks say so. Strings that hold a line break lose
                // where it falls among the lines, so such a diff is marked cut short and undo
                // refuses it.
                None => {
                    let mut diff: String = edits
                        .iter()
                        .flat_map(|edit| {
                            super::line_diff(str_at(edit, "old_string"), str_at(edit, "new_string"))
                                .lines()
                                .map(|line| {
                                    let line = if line == "@@" {
                                        flowmux_state::chat_history::PARTIAL_HUNK
                                    } else {
                                        line
                                    };
                                    format!("{line}\n")
                                })
                                .collect::<Vec<_>>()
                        })
                        .collect();
                    let breaks = edits.iter().any(|edit| {
                        str_at(edit, "old_string").contains('\n')
                            || str_at(edit, "new_string").contains('\n')
                    });
                    if breaks && !diff.is_empty() {
                        diff.push_str("… (truncated)");
                    }
                    diff
                }
            }
        }
        "Write" => {
            let path = str_at(input, "file_path");
            let content = str_at(input, "content");
            match existing_text(path) {
                Some(before) => super::file_diff(&before, content),
                // A file too large or not text to compare is not a new one: its diff is marked
                // cut short, so undoing it is refused rather than removing the file.
                None if !path.is_empty() && std::path::Path::new(path).exists() => format!(
                    "{}\n… (truncated)",
                    super::line_diff("", content).trim_end()
                ),
                None => super::created_diff(content),
            }
        }
        _ => String::new(),
    }
}

/// A file's text before a call writes it; `None` for a missing, binary or large file.
fn existing_text(path: &str) -> Option<String> {
    const MAX_READ: u64 = 1024 * 1024;
    let path = std::path::Path::new(path);
    if !path.is_absolute() || std::fs::metadata(path).ok()?.len() > MAX_READ {
        return None;
    }
    String::from_utf8(std::fs::read(path).ok()?).ok()
}

fn tool_work(block: &Value, parent: Option<&str>) -> Work {
    let input = &block["input"];
    let tool = str_at(block, "name");
    // An agent's prompt lives in its record; each progress update saves the record again.
    let detail = if is_agent(block) {
        str_at(input, "subagent_type").to_owned()
    } else {
        input.to_string()
    };
    Work {
        id: str_at(block, "id").into(),
        title: match tool {
            "Monitor" if !str_at(input, "description").trim().is_empty() => {
                format!(
                    "Monitor · {}",
                    clip(str_at(input, "description").trim(), 150)
                )
            }
            _ if is_agent(block) => {
                format!("Agent · {}", clip(str_at(input, "description"), 150))
            }
            _ => format!("Tool · {tool}"),
        },
        detail: clip(detail.trim(), detail_limit(parent)),
        running: true,
        failed: false,
        read: matches!(tool, "Read" | "Grep" | "Glob"),
        changes: input["file_path"]
            .as_str()
            .filter(|_| matches!(tool, "Edit" | "Write" | "MultiEdit"))
            .map(|path| {
                vec![Change {
                    path: path.into(),
                    diff: clip(&edit_diff(tool, input), 8192),
                }]
            })
            .unwrap_or_default(),
        check: None,
        parent: parent.map(str::to_owned),
        agent: is_agent(block).then(|| {
            Box::new(Subagent {
                kind: clip(str_at(input, "subagent_type"), 200),
                prompt: clip(str_at(input, "prompt"), 8192),
                background: input["run_in_background"] == true,
                ..Subagent::default()
            })
        }),
    }
}

/// Ends an Agent call with its reply; Claude's structured result holds it without the
/// hand-back notice Claude Code wraps around the reply it gives the model.
fn agent_result(work: &mut Work, block: &Value, result: &Value) {
    work.running = false;
    let Some(agent) = work.agent.as_mut() else {
        return;
    };
    let mut report = values(&result["content"])
        .filter_map(|item| item["text"].as_str())
        .filter(|text| !text.trim_start().starts_with("<tools-used-before-summary>"))
        .collect::<Vec<_>>()
        .join("\n");
    if report.trim().is_empty() {
        let content = &block["content"];
        let text = content.as_str().map(str::to_owned).unwrap_or_else(|| {
            values(content)
                .filter_map(|item| item["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        });
        report = unwrap_handback(&text);
    }
    let error = block["is_error"] == true;
    agent.stopped = error
        && ["interrupted by user", "doesn't want to proceed"]
            .iter()
            .any(|cause| report.contains(cause));
    work.failed = error && !agent.stopped;
    if let Some(tokens) = result["totalTokens"].as_u64() {
        agent.tokens = tokens;
    }
    if let Some(uses) = result["totalToolUseCount"].as_u64() {
        agent.tool_uses = uses;
    }
    if let Some(duration) = result["totalDurationMs"].as_u64() {
        agent.duration_ms = duration;
    }
    if let Some(model) = result["resolvedModel"].as_str() {
        agent.model = clip(model, 200);
    }
    agent.activity.clear();
    agent.report = if agent.stopped {
        String::new()
    } else {
        clip(report.trim(), MAX_DETAIL)
    };
    work.detail = clip(
        &format!("{}\n{}", work.detail, agent.report),
        detail_limit(work.parent.as_deref()),
    );
}

/// The reply inside Claude Code's hand-back notice: the indented lines after its first line.
fn unwrap_handback(text: &str) -> String {
    let start = if text.starts_with("[Subagent hand-back]") {
        Some(0)
    } else {
        text.find("\n[Subagent hand-back]").map(|at| at + 1)
    };
    let Some(start) = start else {
        return text.trim().to_owned();
    };
    text[start..]
        .lines()
        .skip(1)
        .take_while(|line| line.trim().is_empty() || line.starts_with("  "))
        .map(|line| line.strip_prefix("  ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Claude's running totals for an agent; each report replaces the last.
fn agent_usage(agent: &mut Subagent, usage: &Value) {
    if let Some(tokens) = usage["total_tokens"].as_u64() {
        agent.tokens = tokens;
    }
    if let Some(uses) = usage["tool_uses"].as_u64() {
        agent.tool_uses = uses;
    }
    if let Some(duration) = usage["duration_ms"].as_u64() {
        agent.duration_ms = duration;
    }
}

fn tool_result(work: &mut Work, block: &Value) {
    work.running = false;
    work.failed = block["is_error"] == true;
    let content = &block["content"];
    let detail = content.as_str().map(str::to_owned).unwrap_or_else(|| {
        values(content)
            .filter_map(|item| item["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    });
    work.detail = clip(
        &format!("{}\n{detail}", work.detail),
        detail_limit(work.parent.as_deref()),
    );
}

/// Subagents can run many tools; their rows keep less detail so the history stays small.
fn detail_limit(parent: Option<&str>) -> usize {
    if parent.is_some() {
        4096
    } else {
        MAX_DETAIL
    }
}

fn agent_name(title: &str) -> &str {
    title.strip_prefix("Agent · ").unwrap_or(title)
}

/// Drops a finished agent and the rows it ran.
fn forget(subagents: &mut HashMap<String, Work>, id: &str) {
    subagents.retain(|key, work| key != id && work.parent.as_deref() != Some(id));
}

/// A subagent's tool calls nest under its Agent call. Its text and images stay out of the
/// main answer; the Agent call's result carries its report.
async fn subagent(
    session: &mut Session,
    events: &Sender<Event>,
    parent: &str,
    kind: &str,
    frame: &Value,
) -> Result<()> {
    if !session.subagents.contains_key(parent) {
        return Ok(());
    }
    let blocks = values(&frame["message"]["content"]);
    match kind {
        "assistant" => {
            let model = str_at(&frame["message"], "model");
            // The agent's latest words show what it does until its next report.
            let said = values(&frame["message"]["content"])
                .filter(|block| block["type"] == "text")
                .map(|block| str_at(block, "text"))
                .flat_map(str::lines)
                .map(str::trim)
                // Injected reminders end in markup, which says nothing of the agent's work.
                .filter(|line| !line.is_empty() && !line.starts_with('<'))
                .last();
            if let Some(agent) = session
                .subagents
                .get_mut(parent)
                .filter(|work| work.running)
                .and_then(|work| work.agent.as_mut())
            {
                let before = agent.clone();
                if !model.is_empty() && model != "<synthetic>" {
                    agent.model = clip(model, 200);
                }
                if let Some(said) = said {
                    agent.activity = clip(said, 300);
                }
                if *agent != before {
                    emit(events, Event::Work(session.subagents[parent].clone())).await?;
                }
            }
            // Each frame repeats one block, so its own ID keeps the blocks apart.
            let message = match str_at(frame, "uuid") {
                "" => str_at(&frame["message"], "id"),
                uuid => uuid,
            };
            for (index, block) in blocks.enumerate() {
                match str_at(block, "type") {
                    "text" if !str_at(block, "text").trim().is_empty() => {
                        emit(
                            events,
                            Event::Text {
                                id: format!("{parent}:{message}:{index}"),
                                kind: TextKind::Answer,
                                text: clip(str_at(block, "text"), MAX_ANSWER),
                                append: false,
                                parent: Some(parent.to_owned()),
                            },
                        )
                        .await?;
                    }
                    "tool_use" => {
                        let work = tool_work(block, Some(parent));
                        session.subagents.insert(work.id.clone(), work.clone());
                        emit(events, Event::Work(work)).await?;
                    }
                    _ => {}
                }
            }
        }
        "user" => {
            for block in blocks.filter(|block| block["type"] == "tool_result") {
                if let Some(work) = session.subagents.get_mut(str_at(block, "tool_use_id")) {
                    tool_result(work, block);
                    emit(events, Event::Work(work.clone())).await?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// A token count as people read it: 840, 15k, 152k.
fn short_count(count: u64) -> String {
    if count < 1000 {
        count.to_string()
    } else {
        format!("{}k", (count + 500) / 1000)
    }
}

/// A background Bash or Monitor call and the file its output goes to.
pub(super) struct Shell {
    task: String,
    work: Work,
    output: Option<std::path::PathBuf>,
    shown: String,
}

/// The last part of a shell's output, as much as a row shows.
fn tail(path: &std::path::Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    const SHOWN: u64 = 2048;
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(SHOWN)))
        .ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    // A cut at the start can split a character or a line; show whole lines.
    let text = match (length > SHOWN, text.find('\n')) {
        (true, Some(line)) => &text[line + 1..],
        _ => &text,
    };
    Some(text.trim_end().to_owned())
}

/// Where Claude says a background shell writes its output.
fn output_file(result: &str) -> Option<std::path::PathBuf> {
    let (_, rest) = result.split_once("Output is being written to: ")?;
    let path = rest.split_whitespace().next()?.trim_end_matches('.');
    Some(path.into())
}

impl Shell {
    /// The shell's row with the output shown last.
    fn row(&self) -> Work {
        let mut work = self.work.clone();
        if !self.shown.is_empty() {
            work.detail = clip(&format!("{}\n{}", work.detail, self.shown), MAX_DETAIL);
        }
        work
    }
}

/// Shows what each background shell wrote since it was last shown.
pub(super) async fn shell_output(session: &mut Session, events: &Sender<Event>) -> Result<()> {
    for shell in session.shells.values_mut() {
        let Some(output) = shell.output.as_deref().and_then(tail) else {
            continue;
        };
        if output.is_empty() || output == shell.shown {
            continue;
        }
        shell.shown = output;
        // Only the start and the end of a shell are saved, so a long one keeps history small.
        emit(events, Event::Output(shell.row())).await?;
    }
    Ok(())
}

/// Marks the shells still running as ended by `reason`, when Claude goes away before them.
pub(super) async fn end_shells(
    session: &mut Session,
    events: &Sender<Event>,
    reason: &str,
) -> Result<()> {
    for (_, shell) in session.shells.drain() {
        let mut work = shell.row();
        work.running = false;
        work.detail = clip(&format!("{}\n{reason}", work.detail), MAX_DETAIL);
        emit(events, Event::Work(work)).await?;
    }
    Ok(())
}

/// The rows of shells still running, which the end of a turn must not mark done.
pub(super) fn shell_rows(session: &Session) -> Vec<Work> {
    session.shells.values().map(Shell::row).collect()
}

/// A background shell starts with its Bash call and ends with its notification.
async fn shell(
    session: &mut Session,
    events: &Sender<Event>,
    frame: &Value,
    id: &str,
) -> Result<()> {
    match str_at(frame, "subtype") {
        "task_started" if frame["is_backgrounded"] == true && !session.shells.contains_key(id) => {
            if let Some(work) = session.active.as_ref().and_then(|turn| turn.work.get(id)) {
                let mut work = work.clone();
                let output = if work.running {
                    None
                } else {
                    work.running = true;
                    emit(events, Event::Work(work.clone())).await?;
                    output_file(&work.detail)
                };
                let shell = Shell {
                    task: str_at(frame, "task_id").into(),
                    output,
                    work,
                    shown: String::new(),
                };
                session.shells.insert(id.into(), shell);
            }
        }
        "task_notification" => {
            let Some(shell) = session.shells.remove(id) else {
                return Ok(());
            };
            let mut work = shell.work;
            let status = str_at(frame, "status");
            work.running = false;
            work.failed = !matches!(status, "completed" | "stopped" | "killed");
            let output = frame["output_file"]
                .as_str()
                .map(std::path::PathBuf::from)
                .or(shell.output)
                .and_then(|path| tail(&path))
                .unwrap_or_default();
            work.detail = clip(
                &format!("{}\n{}\n{output}", work.detail, str_at(frame, "summary")),
                MAX_DETAIL,
            );
            emit(events, Event::Work(work)).await?;
        }
        _ => {}
    }
    Ok(())
}

/// Claude reports each agent's lifecycle; a background agent ends with its notification,
/// after which Claude answers in a turn of its own.
async fn task(session: &mut Session, events: &Sender<Event>, frame: &Value) -> Result<()> {
    let id = str_at(frame, "tool_use_id");
    let subtype = str_at(frame, "subtype");
    if id.is_empty() && subtype == "task_notification" {
        // Claude can identify the notification by task ID alone.
        let task_id = str_at(frame, "task_id");
        if let Some(id) = session.shells.iter().find_map(|(id, shell)| {
            (!task_id.is_empty() && shell.task == task_id).then(|| id.clone())
        }) {
            return shell(session, events, frame, &id).await;
        }
    }
    // A shell's notification does not say it is a shell; its call does.
    if str_at(frame, "task_type") == "local_bash" || session.shells.contains_key(id) {
        return shell(session, events, frame, id).await;
    }
    if !matches!(
        str_at(frame, "task_type"),
        "" | "local_agent" | "local_workflow"
    ) {
        return Ok(());
    }
    match subtype {
        "task_started" => {
            let background = frame["is_backgrounded"] == true;
            if background {
                session.background.insert(id.into());
            }
            let task = str_at(frame, "task_id");
            if !task.is_empty() && session.subagents.contains_key(id) {
                session.agent_tasks.insert(id.into(), task.into());
            }
            if let Some(work) = session.subagents.get_mut(id) {
                if let Some(agent) = work
                    .agent
                    .as_mut()
                    .filter(|agent| background && !agent.background)
                {
                    agent.background = background;
                    emit(events, Event::Work(work.clone())).await?;
                }
            }
        }
        "task_progress" => {
            let background = session.background.contains(id);
            if let Some(work) = session
                .subagents
                .get_mut(id)
                .filter(|work| work.agent.is_some())
            {
                // The turn that started the agent may have ended and marked its row done.
                if background {
                    work.running = true;
                }
                if let Some(agent) = work.agent.as_mut() {
                    let activity = str_at(frame, "description");
                    if !activity.is_empty() {
                        agent.activity = clip(activity, 300);
                    }
                    agent_usage(agent, &frame["usage"]);
                }
                emit(events, Event::Work(work.clone())).await?;
            }
        }
        "task_notification" if session.background.remove(id) => {
            session.agent_tasks.remove(id);
            if let Some(mut work) = session.subagents.remove(id) {
                let status = str_at(frame, "status");
                let summary = str_at(frame, "summary");
                work.running = false;
                if let Some(agent) = work.agent.as_mut() {
                    agent.stopped = matches!(status, "stopped" | "killed");
                    agent.activity.clear();
                    agent_usage(agent, &frame["usage"]);
                    // A stopped agent's summary only repeats its description.
                    if !agent.stopped {
                        agent.report = clip(summary, MAX_DETAIL);
                    }
                }
                let stopped = work.agent.as_ref().is_some_and(|agent| agent.stopped);
                work.failed = status != "completed" && !stopped;
                if !stopped {
                    work.detail = clip(&format!("{}\n{summary}", work.detail), MAX_DETAIL);
                }
                if session.active.as_ref().is_none_or(|turn| turn.approvals) {
                    session.notified.push(agent_name(&work.title).to_owned());
                }
                emit(events, Event::Work(work)).await?;
            }
            forget(&mut session.subagents, id);
        }
        // A foreground agent ends with its tool result; its notification carries totals.
        "task_notification" => {
            if let Some(work) = session.subagents.get_mut(id) {
                if let Some(agent) = work.agent.as_mut() {
                    agent_usage(agent, &frame["usage"]);
                    emit(events, Event::Work(work.clone())).await?;
                }
            }
        }
        // Claude compacts the conversation, on its own or for `/compact`, and says so.
        "status" if frame["status"] == "compacting" && frame["parent_tool_use_id"].is_null() => {
            if let Some(turn) = session
                .active
                .as_mut()
                .filter(|turn| turn.compaction.is_none())
            {
                let row = status_row(
                    format!("compact:{}", str_at(frame, "uuid")),
                    "Compacting context".into(),
                    true,
                );
                turn.compaction = Some(row.clone());
                emit(events, Event::Work(row)).await?;
            }
        }
        "compact_boundary" if frame["parent_tool_use_id"].is_null() => {
            let metadata = &frame["compact_metadata"];
            let mut title = match str_at(metadata, "trigger") {
                "manual" => "Compacted context".to_owned(),
                _ => "Compacted context · automatic".to_owned(),
            };
            if let Some(tokens) = metadata["pre_tokens"].as_u64() {
                title.push_str(&format!(" · {} tokens before", short_count(tokens)));
            }
            let id = match session
                .active
                .as_mut()
                .and_then(|turn| turn.compaction.take())
            {
                Some(row) => row.id,
                None => format!("compact:{}", str_at(frame, "uuid")),
            };
            emit(events, Event::Work(status_row(id, title, false))).await?;
        }
        // Claude retries a failed API request on its own; the turn is not stuck meanwhile.
        "api_retry" if frame["parent_tool_use_id"].is_null() => {
            let Some(turn) = session.active.as_mut() else {
                return Ok(());
            };
            let mut title = "Retrying the request".to_owned();
            if let (Some(attempt), Some(most)) =
                (frame["attempt"].as_u64(), frame["max_retries"].as_u64())
            {
                title.push_str(&format!(" · attempt {attempt} of {most}"));
            }
            match frame["error_status"].as_u64() {
                Some(status) => title.push_str(&format!(" · API error {status}")),
                None => {
                    if let Some(error) = frame["error"].as_str().filter(|error| !error.is_empty()) {
                        title.push_str(&format!(" · {}", clip(error, 120)));
                    }
                }
            }
            let id = turn.retry.as_ref().map_or_else(
                || format!("retry:{}", str_at(frame, "uuid")),
                |row| row.id.clone(),
            );
            let row = status_row(id, title, true);
            turn.retry = Some(row.clone());
            emit(events, Event::Work(row)).await?;
        }
        "init" | "status"
            if frame["parent_tool_use_id"].is_null()
                && (subtype == "init" || frame["status"] == "requesting") =>
        {
            match session.active.as_mut() {
                // Claude answers in the approvals turn, which now ends with its result.
                Some(turn) if turn.approvals => {
                    turn.approvals = false;
                    session.notified.clear();
                }
                Some(_) => {}
                // Each top-level init opens a native turn. Older Claude versions can
                // continue at requesting without an init, after a known notification.
                None if subtype == "init"
                    || (!session.input_pending
                        && (!session.notified.is_empty() || session.expect_more)) =>
                {
                    let text = if session.notified.is_empty() {
                        "Claude continued".to_owned()
                    } else {
                        format!(
                            "Background agent finished · {}",
                            std::mem::take(&mut session.notified).join(", ")
                        )
                    };
                    session.expect_more = false;
                    session.active = Some(Turn {
                        own: true,
                        ..Turn::default()
                    });
                    emit(
                        events,
                        Event::Began {
                            message: Message {
                                text,
                                images: Vec::new(),
                            },
                        },
                    )
                    .await?;
                }
                None => {}
            }
        }
        _ => {}
    }
    Ok(())
}

/// The latest request's prompt plus its output fill the context.
async fn context_used(session: &mut Session, events: &Sender<Event>, usage: &Value) -> Result<()> {
    let tokens = [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
        "output_tokens",
    ]
    .iter()
    .filter_map(|key| usage[*key].as_u64())
    .sum::<u64>();
    if tokens == 0 {
        return Ok(());
    }
    session.context_used = tokens;
    context_changed(session, events).await
}

async fn context_changed(session: &Session, events: &Sender<Event>) -> Result<()> {
    match session.context_window {
        Some(window) if window > 0 => {
            emit(
                events,
                Event::Usage {
                    used: session.context_used,
                    window,
                },
            )
            .await
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Claude Code streams a thinking block at index 0 before the text at
    /// index 1, then repeats each block alone in an `assistant` frame. Hidden thinking, which
    /// arrives empty, shows nothing.
    #[tokio::test]
    async fn streamed_and_final_text_after_thinking_share_one_id() {
        let mut wire = Wire::start(
            Provider::Claude,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        for input in [
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_1"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking"}}}),
            json!({"type":"assistant","message":{"id":"msg_1","content":[{"type":"thinking","thinking":"..."}]}}),
            json!({"type":"stream_event","event":{"type":"content_block_stop","index":0}}),
            json!({"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"text"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"391"}}}),
            json!({"type":"assistant","message":{"id":"msg_1","content":[{"type":"text","text":"391"}]}}),
            json!({"type":"stream_event","event":{"type":"content_block_stop","index":1}}),
            json!({"type":"assistant","message":{"id":"msg_2","content":[{"type":"thinking","thinking":"","signature":"s"}]}}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut ids = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Text { id, kind, .. } = event {
                ids.push((id, kind));
            }
        }
        // The thinking shows as reasoning in a row of its own.
        let (thinking, answer) = (TextKind::Reasoning, TextKind::Answer);
        assert_eq!(
            ids,
            [
                ("msg_1:0".into(), thinking),
                ("msg_1:1".into(), answer),
                ("msg_1:1".into(), answer)
            ]
        );
    }

    /// The window arrives with the first result; later messages update the use.
    #[tokio::test]
    async fn context_use_follows_main_messages_once_the_window_is_known() {
        let mut wire = Wire::start(
            Provider::Claude,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        let usage = json!({"input_tokens":2,"cache_creation_input_tokens":28804,"cache_read_input_tokens":11723,"output_tokens":8});
        for input in [
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m1","usage":usage}}}),
            json!({"type":"result","modelUsage":{"claude-opus":{"contextWindow":1000000},"claude-haiku":{"contextWindow":200000}}}),
            json!({"type":"stream_event","parent_tool_use_id":"tool","event":{"type":"message_start","message":{"id":"sub","usage":{"input_tokens":900000}}}}),
            json!({"type":"stream_event","event":{"type":"message_delta","usage":{"input_tokens":2,"cache_read_input_tokens":40529,"output_tokens":113}}}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut usage = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Usage { used, window } = event {
                usage.push((used, window));
            }
        }
        assert_eq!(usage, [(40537, 1_000_000), (40644, 1_000_000)]);
    }

    /// Claude Code's own count wins over the window guessed from a turn's models.
    #[tokio::test]
    async fn the_context_use_claude_reports_sets_the_gauge() {
        let mut wire = Wire::start(
            Provider::Claude,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        let (events, received) = async_channel::unbounded();
        for input in [
            json!({"type":"control_response","response":{"subtype":"success","request_id":CONTEXT_REQUEST,
                "response":{"totalTokens":21457,"maxTokens":200000}}}),
            json!({"type":"result","modelUsage":{"claude-opus":{"contextWindow":1000000}}}),
            json!({"type":"stream_event","event":{"type":"message_delta","usage":{"cache_read_input_tokens":30000}}}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut usage = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Usage { used, window } = event {
                usage.push((used, window));
            }
        }
        assert_eq!(usage, [(21457, 200_000), (30000, 200_000)]);
    }

    #[test]
    fn claude_todos_are_the_turns_plan() {
        let input = json!({"todos":[{"content":"Read the code","status":"completed"},
            {"content":"Fix the bug","status":"in_progress"},{"content":"Test it","status":"pending"}]});
        let plan = todo_plan(&input);
        assert_eq!(plan.id, "turn-plan");
        assert_eq!(plan.detail, "✓ Read the code\n→ Fix the bug\n○ Test it");
    }

    #[test]
    fn claude_edits_show_the_lines_they_change() {
        let edit = json!({"old_string":"let a = 1;\nlet b = 2;","new_string":"let a = 3;"});
        assert_eq!(
            edit_diff("Edit", &edit),
            "@@ within lines\n-let a = 1;\n-let b = 2;\n+let a = 3;\n… (truncated)"
        );
        let multi = json!({"edits":[{"old_string":"x","new_string":"y"},{"old_string":"","new_string":"z"}]});
        assert_eq!(
            edit_diff("MultiEdit", &multi),
            "@@ within lines\n-x\n+y\n@@ within lines\n+z\n"
        );
        // A string ending in a line break loses where it falls; undo is refused for it.
        let edit = json!({"old_string":"foo","new_string":"bar\n"});
        assert!(edit_diff("Edit", &edit).ends_with("… (truncated)"));
        assert_eq!(
            edit_diff("Write", &json!({"content":"one\ntwo"})),
            "--- /dev/null\n@@\n+one\n+two\n\\ No newline at end of file\n"
        );
        // A Write over an existing file shows what it replaces, not the whole file as new.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("notes.txt");
        std::fs::write(&path, "one\ntwo\nthree").unwrap();
        let write = json!({"file_path": path, "content":"one\n2\nthree"});
        assert_eq!(
            edit_diff("Write", &write),
            "@@\n one\n-two\n+2\n three\n\\ No newline at end of file\n"
        );
        // One that cannot be compared is not shown as a new file.
        std::fs::write(&path, vec![0xff; 16]).unwrap();
        let write = json!({"file_path": path, "content":"new"});
        assert_eq!(edit_diff("Write", &write), "@@\n+new\n… (truncated)");
        // A deletion keeps the lines around it, so undo can put it back where it was.
        std::fs::write(&path, "debug();\nkeep();\n").unwrap();
        let edit = json!({"file_path": path, "old_string":"debug();\n","new_string":""});
        assert_eq!(edit_diff("Edit", &edit), "@@\n-debug();\n keep();\n");
        let multi = json!({"file_path": path, "edits":[
            {"old_string":"debug();","new_string":"trace();"},
            {"old_string":"keep","new_string":"hold"}]});
        assert_eq!(
            edit_diff("MultiEdit", &multi),
            "@@\n-debug();\n-keep();\n+trace();\n+hold();\n"
        );
        // A one-line change inside a larger replaced string counts as one line.
        let edit = json!({"old_string":"a\nb\nc\nd","new_string":"a\nB\nc\nd"});
        assert_eq!(
            edit_diff("Edit", &edit),
            "@@ within lines\n a\n-b\n+B\n c\n d\n… (truncated)"
        );
    }

    #[tokio::test]
    async fn a_rate_limit_event_reports_the_limit() {
        let mut wire = Wire::start(
            Provider::Claude,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        let (events, received) = async_channel::unbounded();
        let limit = json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected",
            "resetsAt":1_800_000_000,"utilization":0.97}});
        frame(&mut wire, &mut session, &events, &limit)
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
        assert!(reached);
        assert_eq!((used_percent, resets_at), (Some(97), Some(1_800_000_000)));
    }

    /// A turn's result reports what it read, cached input included, and wrote, and where it
    /// ended.
    #[tokio::test]
    async fn a_result_reports_the_tokens_its_turn_spent() {
        let mut wire = Wire::start(
            Provider::Claude,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        // Claude reports the session's running cost; the turn's is what this one added.
        session.cost_total = 0.25;
        let result = json!({"type":"result","subtype":"success","total_cost_usd":0.75,"usage":{"input_tokens":12,
            "cache_creation_input_tokens":3000,"cache_read_input_tokens":40000,"output_tokens":850}});
        // The turn's last message of the main conversation is where a rewind resumes.
        for input in [
            json!({"type":"assistant","uuid":"m1","parent_tool_use_id":null,"message":{"id":"a","content":[]}}),
            json!({"type":"assistant","uuid":"sub","parent_tool_use_id":"agent","message":{"id":"b","content":[]}}),
            result,
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut seen = Vec::new();
        while let Ok(event) = received.recv().await {
            match event {
                Event::Spent {
                    input,
                    output,
                    cost,
                } => seen.push(format!("spent {input} {output} {cost:?}")),
                Event::Checkpoint(id) => seen.push(format!("checkpoint {id}")),
                Event::Finished { status, .. } => seen.push(status),
                _ => {}
            }
        }
        assert_eq!(
            seen,
            ["spent 43012 850 Some(0.5)", "checkpoint m1", "Completed"]
        );
    }

    /// The frames Claude Code 2.1.332 sends for two foreground agents run in parallel.
    #[tokio::test]
    async fn parallel_agents_report_progress_totals_and_their_reply() {
        let mut wire = Wire::start(
            Provider::Claude,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        let handback = "  <tools-used-before-summary>Read</tools-used-before-summary>\n  \n[Subagent hand-back] The text below is the final report. The report follows:\n  hello\n\n  done\nagentId: secret";
        for input in [
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"a","name":"Agent",
                "input":{"description":"Read a.txt","subagent_type":"general-purpose","prompt":"Read a.txt"}}]}}),
            json!({"type":"system","subtype":"task_started","task_id":"ta","tool_use_id":"a","description":"Read a.txt",
                "subagent_type":"general-purpose","is_backgrounded":false,"task_type":"local_agent"}),
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"b","name":"Agent",
                "input":{"description":"List files","subagent_type":"Explore","prompt":"ls"}}]}}),
            json!({"type":"system","subtype":"task_started","task_id":"tb","tool_use_id":"b","is_backgrounded":false,"task_type":"local_agent"}),
            json!({"type":"system","subtype":"task_progress","task_id":"ta","tool_use_id":"a","description":"Reading a.txt",
                "usage":{"total_tokens":24447,"tool_uses":1,"duration_ms":2020},"last_tool_name":"Read"}),
            json!({"type":"assistant","parent_tool_use_id":"a","message":{"id":"s0","model":"claude-haiku-5-5",
                "content":[{"type":"text","text":"Checking.\n</system-reminder>"}]}}),
            json!({"type":"assistant","parent_tool_use_id":"a","message":{"id":"s1","model":"claude-haiku-5-5",
                "content":[{"type":"tool_use","id":"read","name":"Read","input":{"file_path":"a.txt"}}]}}),
            json!({"type":"user","parent_tool_use_id":"a","message":{"content":[{"type":"tool_result","tool_use_id":"read","content":"hello"}]}}),
            json!({"type":"system","subtype":"task_notification","task_id":"ta","tool_use_id":"a","status":"completed",
                "summary":"hello","usage":{"total_tokens":34558,"tool_uses":1,"duration_ms":4187}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a","content":[{"type":"text","text":handback}]}]},
                "tool_use_result":{"status":"completed","content":[{"type":"text","text":"<tools-used-before-summary>Read</tools-used-before-summary>\n"},
                    {"type":"text","text":"hello\n\ndone"}],"resolvedModel":"claude-haiku-5-5","totalDurationMs":4188,"totalTokens":34558,"totalToolUseCount":1}}),
            // A reply Claude Code sent without its structured result still loses the notice.
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b","content":[{"type":"text","text":handback}]}]}}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut latest = HashMap::new();
        let mut activities = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Work(work) = event {
                if let Some(agent) = &work.agent {
                    if !agent.activity.is_empty() {
                        activities.push(agent.activity.clone());
                    }
                }
                latest.insert(work.id.clone(), work);
            }
        }
        activities.dedup();
        assert_eq!(activities, ["Reading a.txt", "Checking."]);
        let a = &latest["a"];
        let agent = a.agent.as_ref().unwrap();
        assert!(!a.running && !a.failed && !agent.stopped);
        assert_eq!(agent.kind, "general-purpose");
        assert_eq!(agent.prompt, "Read a.txt");
        assert_eq!(agent.report, "hello\n\ndone");
        assert_eq!(
            (agent.tokens, agent.tool_uses, agent.duration_ms),
            (34558, 1, 4188)
        );
        assert_eq!(agent.model, "claude-haiku-5-5");
        assert!(agent.activity.is_empty());
        let b = latest["b"].agent.as_ref().unwrap();
        assert_eq!(b.report, "hello\n\ndone");
        for work in latest.values() {
            assert!(!work.detail.contains("secret") && !work.detail.contains("hand-back"));
        }
        assert!(latest["read"].parent.as_deref() == Some("a") && latest["read"].agent.is_none());
        assert!(session.subagents.is_empty() && session.agent_tasks.is_empty());
    }

    /// A stopped background agent ends stopped, and a background shell is no agent.
    #[tokio::test]
    async fn a_stopped_background_agent_and_a_background_shell() {
        // Stopping writes to the agent; `cat` given Claude's arguments may already have exited.
        let directory = tempfile::tempdir().unwrap();
        let echo = echo_agent(directory.path());
        let mut wire = Wire::start(
            Provider::Claude,
            &echo,
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        for input in [
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"bg","name":"Agent",
                "input":{"description":"Slow sleeper","subagent_type":"general-purpose","prompt":"sleep","run_in_background":true}},
                {"type":"tool_use","id":"sh","name":"Bash","input":{"command":"sleep 60","run_in_background":true}}]}}),
            json!({"type":"system","subtype":"task_started","task_id":"t","tool_use_id":"bg","is_backgrounded":true,"task_type":"local_agent"}),
            json!({"type":"system","subtype":"task_started","task_id":"s","tool_use_id":"sh","is_backgrounded":true,"task_type":"local_bash"}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"bg","content":"Async agent launched successfully."},
                {"type":"tool_result","tool_use_id":"sh","content":"Command running in background with ID: s"}]}}),
            json!({"type":"result","subtype":"success","result":"launched"}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        // `/bin/cat` rejects Claude's flags and exits, so a stop request cannot be written here.
        assert_eq!(
            session.agent_tasks.keys().collect::<Vec<_>>(),
            [&"bg".to_owned()]
        );
        // A background shell is stopped through its task, like an agent.
        assert!(stop_agent(&mut wire, &session, "sh").await.unwrap());
        for input in [
            json!({"type":"system","subtype":"task_updated","task_id":"t","patch":{"status":"killed"}}),
            json!({"type":"system","subtype":"task_notification","task_id":"t","tool_use_id":"bg","status":"stopped","summary":"Slow sleeper"}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut latest = HashMap::new();
        while let Ok(event) = received.recv().await {
            if let Event::Work(work) = event {
                latest.insert(work.id.clone(), work);
            }
        }
        let bg = &latest["bg"];
        let agent = bg.agent.as_ref().unwrap();
        assert!(!bg.running && !bg.failed && agent.stopped && agent.background);
        assert!(agent.report.is_empty());
        // The shell runs on past its turn until its own notification.
        let shell = &latest["sh"];
        assert!(shell.running && shell.agent.is_none());
        assert!(shell.detail.contains("Command running in background"));
        assert!(session.background.is_empty() && session.agent_tasks.is_empty());
        assert!(!stop_agent(&mut wire, &session, "bg").await.unwrap());
    }

    #[test]
    fn a_permission_request_reads_as_its_command_file_or_address() {
        let bash = approval_detail(
            "Bash",
            &json!({"command":"rm -rf build","description":"Remove the build folder"}),
            &json!({"decision_reason":"Not in the allow list","blocked_path":"/w/build"}),
        );
        assert_eq!(
            bash,
            "Remove the build folder\n\n$ rm -rf build\n\nReason: Not in the allow list\n\nNeeds access to: /w/build"
        );
        let edit = approval_detail(
            "Edit",
            &json!({"file_path":"/w/a.rs","old_string":"a","new_string":"b"}),
            &json!({}),
        );
        assert!(edit.starts_with("/w/a.rs\n\n@@") && edit.contains("-a") && edit.contains("+b"));
        assert_eq!(
            approval_detail(
                "WebFetch",
                &json!({"url":"https://x.dev","prompt":"Read it"}),
                &json!({})
            ),
            "https://x.dev\n\nRead it"
        );
        // Another tool shows its input, laid out.
        assert_eq!(
            approval_detail("mcp__db__query", &json!({"sql":"select 1"}), &json!({})),
            "{\n  \"sql\": \"select 1\"\n}"
        );
    }

    /// Claude's retries of a failed request and its compaction show as steps of the turn.
    #[tokio::test]
    async fn retries_and_compaction_show_in_the_turn() {
        let directory = tempfile::tempdir().unwrap();
        let mut wire = Wire::start(
            Provider::Claude,
            &echo_agent(directory.path()),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        for input in [
            json!({"type":"system","subtype":"api_retry","uuid":"r1","attempt":1,"max_retries":10,
                "retry_delay_ms":500,"error_status":529,"error":"overloaded_error"}),
            json!({"type":"system","subtype":"api_retry","uuid":"r2","attempt":2,"max_retries":10,
                "retry_delay_ms":1000,"error_status":529,"error":"overloaded_error"}),
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Hi"}]}}),
            // Claude repeats the compacting status until it is done.
            json!({"type":"system","subtype":"status","status":"compacting","uuid":"c1"}),
            json!({"type":"system","subtype":"status","status":"compacting","uuid":"c2"}),
            json!({"type":"system","subtype":"compact_boundary","uuid":"b1",
                "compact_metadata":{"trigger":"auto","pre_tokens":152340}}),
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
        let show = |id: &str| -> Vec<(String, bool)> {
            rows.iter()
                .filter(|row| row.0 == id)
                .map(|row| (row.1.clone(), row.2))
                .collect()
        };
        assert_eq!(
            show("retry:r1"),
            [
                (
                    "Retrying the request · attempt 1 of 10 · API error 529".into(),
                    true
                ),
                (
                    "Retrying the request · attempt 2 of 10 · API error 529".into(),
                    true
                ),
                (
                    "Retried the request · attempt 2 of 10 · API error 529".into(),
                    false
                ),
            ]
        );
        assert_eq!(
            show("compact:c1"),
            [
                ("Compacting context".into(), true),
                (
                    "Compacted context · automatic · 152k tokens before".into(),
                    false
                ),
            ]
        );
    }

    /// The frame order Claude Code sends for a background shell: its call returns at once
    /// with the file its output goes to, and a notification ends it after the turn.
    #[tokio::test]
    async fn a_background_shell_shows_its_output_until_it_ends() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("s.output");
        std::fs::write(&output, "").unwrap();
        let mut wire = Wire::start(
            Provider::Claude,
            &echo_agent(directory.path()),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        let launched = format!(
            "Command running in background with ID: s. Output is being written to: {}. You will be notified when it completes.",
            output.display()
        );
        for input in [
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"sh","name":"Bash",
                "input":{"command":"make","run_in_background":true}}]}}),
            json!({"type":"system","subtype":"task_started","task_id":"s","tool_use_id":"sh","is_backgrounded":true,"task_type":"local_bash"}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"sh","content":launched}]}}),
            json!({"type":"result","subtype":"success","result":"started"}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        let latest = |received: &Receiver<Event>| {
            let mut latest = None;
            while let Ok(event) = received.try_recv() {
                if let Event::Work(work) | Event::Output(work) = event {
                    latest = Some(work);
                }
            }
            latest.expect("the shell's row")
        };
        let row = latest(&received);
        assert!(row.running, "the end of the turn left the shell running");
        std::fs::write(&output, "step 1\nstep 2\n").unwrap();
        shell_output(&mut session, &events).await.unwrap();
        // Output as it comes is shown, not saved.
        assert!(matches!(received.try_recv(), Ok(Event::Output(_))));
        shell_output(&mut session, &events).await.unwrap();
        assert!(received.try_recv().is_err());
        std::fs::write(&output, "step 1\nstep 2\nstep 3\n").unwrap();
        shell_output(&mut session, &events).await.unwrap();
        let row = latest(&received);
        assert!(row.running && row.detail.ends_with("step 2\nstep 3"));
        // Unchanged output is not shown again.
        shell_output(&mut session, &events).await.unwrap();
        assert!(received.try_recv().is_err());
        std::fs::write(&output, "step 1\nstep 2\nfailed\n").unwrap();
        let ended = json!({"type":"system","subtype":"task_notification","task_id":"s","tool_use_id":"sh",
            "status":"failed","output_file":output,"summary":"Background command failed (exit code 2)"});
        frame(&mut wire, &mut session, &events, &ended)
            .await
            .unwrap();
        let row = latest(&received);
        assert!(!row.running && row.failed);
        assert!(row.detail.contains("exit code 2") && row.detail.ends_with("failed"));
        assert!(session.shells.is_empty());

        // A shell is stopped through its task, and one left when the chat ends is ended.
        session.active = Some(Turn::default());
        frame(&mut wire, &mut session, &events, &json!({"type":"assistant","message":{"id":"m2","content":[
            {"type":"tool_use","id":"sh2","name":"Bash","input":{"command":"sleep 60","run_in_background":true}}]}})).await.unwrap();
        frame(
            &mut wire,
            &mut session,
            &events,
            &json!({"type":"system","subtype":"task_started","task_id":"s2",
            "tool_use_id":"sh2","is_backgrounded":true,"task_type":"local_bash"}),
        )
        .await
        .unwrap();
        assert!(stop_agent(&mut wire, &session, "sh2").await.unwrap());
        end_shells(&mut session, &events, "Ended with the chat.")
            .await
            .unwrap();
        let row = latest(&received);
        assert!(!row.running && row.detail.ends_with("Ended with the chat."));
        assert!(session.shells.is_empty());
    }

    /// The frame order Claude Code 2.1.332 sends for a background agent: the turn ends at
    /// launch, the agent works on, and Claude answers its notification in a turn of its own.
    #[tokio::test]
    async fn a_background_agent_reports_after_its_turn_and_starts_the_next() {
        let mut wire = Wire::start(
            Provider::Claude,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        for input in [
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"bg","name":"Agent",
                "input":{"description":"Find callers","subagent_type":"Explore","prompt":"Find","run_in_background":true}}]}}),
            json!({"type":"system","subtype":"task_started","task_id":"t","tool_use_id":"bg","is_backgrounded":true}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"bg","content":[{"type":"text","text":"Async agent launched successfully. agentId: secret"}]}]}}),
            json!({"type":"result","subtype":"success","result":"started"}),
            json!({"type":"assistant","parent_tool_use_id":"bg","message":{"id":"s1","content":[{"type":"tool_use","id":"read","name":"Read","input":{"file_path":"main.rs"}}]}}),
            json!({"type":"system","subtype":"task_progress","task_id":"t","tool_use_id":"bg","description":"Reading main.rs"}),
            json!({"type":"user","parent_tool_use_id":"bg","message":{"content":[{"type":"tool_result","tool_use_id":"read","content":"fn main"}]}}),
            json!({"type":"system","subtype":"task_notification","task_id":"t","tool_use_id":"bg","status":"completed","summary":"Two calls."}),
            json!({"type":"system","subtype":"status","status":"requesting"}),
            json!({"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"helper has two callers."}]}}),
            json!({"type":"result","subtype":"success","result":"helper has two callers."}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut seen = Vec::new();
        while let Ok(event) = received.recv().await {
            match event {
                Event::Work(work) => {
                    assert!(!work.detail.contains("secret"), "{}", work.detail);
                    seen.push(format!(
                        "work {} {}{}",
                        work.id,
                        if work.running { "running" } else { "done" },
                        if work.detail.ends_with("Two calls.") {
                            " reported"
                        } else {
                            ""
                        }
                    ));
                }
                Event::Began { message } => seen.push(format!("began {}", message.text)),
                Event::Text { text, .. } => seen.push(format!("text {text}")),
                Event::Finished { status, .. } => seen.push(format!("finished {status}")),
                _ => {}
            }
        }
        assert_eq!(
            seen,
            [
                "work bg running",
                "finished Completed",
                "work read running",
                "work bg running",
                "work read done",
                "work bg done reported",
                "began Background agent finished · Find callers",
                "text helper has two callers.",
                "finished Completed",
            ]
        );
        assert!(session.subagents.is_empty() && session.background.is_empty());
    }

    #[tokio::test]
    async fn a_monitor_opens_follow_up_turns_while_it_keeps_running() {
        let mut wire = Wire::start(
            Provider::Claude,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        for input in [
            json!({"type":"system","subtype":"init"}),
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"watch","name":"Monitor",
                "input":{"description":"Gate phases","command":"watch gate"}}]}}),
            json!({"type":"system","subtype":"task_started","task_id":"t","tool_use_id":"watch","task_type":"local_bash","is_backgrounded":true}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"watch","content":"Monitor started (task t)."}]}}),
            json!({"type":"result","subtype":"success"}),
            json!({"type":"system","subtype":"init","parent_tool_use_id":"child"}),
            json!({"type":"system","subtype":"init"}),
            json!({"type":"system","subtype":"status","status":"requesting"}),
            json!({"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"Browser phase passed."}]}}),
            json!({"type":"result","subtype":"success","origin":{"kind":"task-notification"}}),
            json!({"type":"system","subtype":"task_notification","task_id":"t","status":"completed","summary":"Gate stream ended"}),
            json!({"type":"system","subtype":"init"}),
            json!({"type":"assistant","message":{"id":"m3","content":[{"type":"text","text":"Gate finished."}]}}),
            json!({"type":"result","subtype":"success","origin":{"kind":"task-notification"}}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut seen = Vec::new();
        while let Ok(event) = received.recv().await {
            match event {
                Event::Work(work) => {
                    assert_eq!(work.title, "Monitor · Gate phases");
                    seen.push(
                        if work.running {
                            "running"
                        } else {
                            assert!(!work.failed && work.detail.contains("Gate stream ended"));
                            "ended"
                        }
                        .to_owned(),
                    );
                }
                Event::Began { message } => seen.push(message.text),
                Event::Text { text, .. } => seen.push(text),
                Event::Finished { status, .. } => seen.push(status),
                _ => {}
            }
        }
        assert_eq!(
            seen,
            [
                "running",
                "running",
                "Completed",
                "running",
                "Claude continued",
                "Browser phase passed.",
                "Completed",
                "running",
                "ended",
                "Claude continued",
                "Gate finished.",
                "Completed",
            ]
        );
        assert!(session.active.is_none() && session.shells.is_empty());
    }

    /// A background agent that asks after its turn ended gets a turn for the approval, and
    /// a waiting message wins over a turn Claude would begin itself.
    #[tokio::test]
    async fn background_approvals_and_continuations_get_their_own_turns() {
        let mut wire = Wire::start(
            Provider::Claude,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        for input in [
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"bg","name":"Agent",
                "input":{"description":"Touch file","subagent_type":"general-purpose","prompt":"touch"}}]}}),
            json!({"type":"system","subtype":"task_started","tool_use_id":"bg","is_backgrounded":true}),
            json!({"type":"result","subtype":"success"}),
            json!({"type":"assistant","parent_tool_use_id":"bg","message":{"id":"s1","content":[{"type":"tool_use","id":"bash","name":"Bash","input":{"command":"touch x"}}]}}),
            json!({"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash",
                "input":{"command":"touch x"},"tool_use_id":"bash","agent_id":"a1"}}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        assert!(session
            .active
            .as_ref()
            .is_some_and(|turn| turn.approvals && turn.own));
        // Claude answering in the approvals turn turns it into an ordinary turn.
        frame(
            &mut wire,
            &mut session,
            &events,
            &json!({"type":"system","subtype":"status","status":"requesting"}),
        )
        .await
        .unwrap();
        assert!(session.active.as_ref().is_some_and(|turn| !turn.approvals));
        frame(
            &mut wire,
            &mut session,
            &events,
            &json!({"type":"result","subtype":"success"}),
        )
        .await
        .unwrap();
        // A message waiting in the queue takes the next turn.
        session.notified.push("Touch file".into());
        session.input_pending = true;
        let requesting = json!({"type":"system","subtype":"status","status":"requesting"});
        frame(&mut wire, &mut session, &events, &requesting)
            .await
            .unwrap();
        assert!(session.active.is_none());
        // A message sent with a report pending may draw a second answer.
        session.input_pending = false;
        session.notified.clear();
        session.expect_more = true;
        frame(&mut wire, &mut session, &events, &requesting)
            .await
            .unwrap();
        assert!(session.active.as_ref().is_some_and(|turn| turn.own));
        drop(events);
        let mut seen = Vec::new();
        while let Ok(event) = received.recv().await {
            match event {
                Event::Began { message } => seen.push(format!("began {}", message.text)),
                Event::Prompt(prompt) => seen.push(format!("prompt {}", prompt.title)),
                Event::Finished { status, .. } => seen.push(format!("finished {status}")),
                _ => {}
            }
        }
        assert_eq!(
            seen,
            [
                "finished Completed",
                "began Background agent needs approval · Touch file",
                "prompt Allow Bash · Agent · Touch file",
                "finished Completed",
                "began Claude continued",
            ]
        );
    }

    /// A message for the running turn goes to Claude as user input, which Claude reads at its
    /// next step.
    #[tokio::test]
    async fn a_steered_message_is_written_as_user_input() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let echo = directory.path().join("claude");
        std::fs::write(&echo, "#!/bin/sh\nexec cat\n").unwrap();
        std::fs::set_permissions(&echo, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut wire = Wire::start(
            Provider::Claude,
            &echo,
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.key = "s1".into();
        steer(&mut wire, &session, "Also check the tests", &[])
            .await
            .unwrap();
        let frame = wire.read().await.unwrap().unwrap();
        assert_eq!(frame["type"], "user");
        assert_eq!(frame["session_id"], "s1");
        assert_eq!(
            frame["message"]["content"],
            json!([{"type":"text","text":"Also check the tests"}])
        );
    }

    /// A frame that arrives while a control request waits for its reply, such as a background
    /// agent's end or its tool approval, is handled afterwards instead of lost or refused.
    #[tokio::test]
    async fn a_frame_during_a_control_request_is_kept() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let agent = directory.path().join("claude");
        std::fs::write(
            &agent,
            r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    request = json.loads(line)
    if request.get("type") == "control_request":
        print(json.dumps({"type":"system","subtype":"task_notification","task_id":"t",
            "tool_use_id":"bg","status":"completed","summary":"Done"}), flush=True)
        print(json.dumps({"type":"system","subtype":"init"}), flush=True)
        print(json.dumps({"type":"control_request","request_id":"ask",
            "request":{"subtype":"can_use_tool","tool_name":"Bash","input":{}}}), flush=True)
        print(json.dumps({"type":"control_response","response":{"subtype":"success",
            "request_id":request["request_id"],"response":{}}}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut wire = Wire::start(
            Provider::Claude,
            &agent,
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let error = send(
            &mut wire,
            &mut Session::new(),
            "A message for the next turn",
            &Settings::default(),
            &[],
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), OWN_TURN_REFUSAL);
        let kept = wire.read().await.unwrap().expect("the deferred frame");
        assert_eq!(kept["subtype"], "task_notification");
        assert_eq!(kept["tool_use_id"], "bg");
        let started = wire.read().await.unwrap().expect("the deferred turn start");
        assert!(turn_init(&started));
        let asked = wire.read().await.unwrap().expect("the deferred approval");
        assert_eq!(asked["request_id"], "ask");
    }

    /// Each model's effort levels come from Claude, which starts at the level it reports. A
    /// chosen level is applied once, before the message, and only when Claude confirms it.
    #[tokio::test]
    async fn claude_effort_is_offered_and_applied_before_the_message() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let agent = directory.path().join("claude");
        let log = directory.path().join("log");
        std::fs::write(
            &agent,
            format!(
                r#"#!/usr/bin/env python3
import json, sys
effort = "high"
def log(text):
    open({log:?}, "a").write(text + "\n")
for line in sys.stdin:
    frame = json.loads(line)
    if frame["type"] == "user":
        log("user")
        continue
    request = frame["request"]
    log(request["subtype"])
    body = {{}}
    if request["subtype"] == "initialize":
        body = {{"models": [{{"value": "default", "supportedEffortLevels": ["low", "high", "max"]}},
                            {{"value": "haiku"}}]}}
    elif request["subtype"] == "get_settings":
        body = {{"applied": {{"effort": effort}}}}
    elif request["subtype"] == "apply_flag_settings":
        level = request["settings"]["effortLevel"]
        effort = level if level != "ignored" else effort
    elif request["subtype"] == "set_permission_mode":
        body = {{"mode": request["mode"]}}
    print(json.dumps({{"type": "control_response", "response": {{"subtype": "success",
        "request_id": frame["request_id"], "response": body}}}}), flush=True)
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut wire = Wire::start(
            Provider::Claude,
            &agent,
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        boot(&mut wire, &mut session).await.unwrap();
        let menu = session.catalog.efforts_for(Some("default"));
        let levels: Vec<_> = menu.choices.iter().map(|choice| &choice.id[..]).collect();
        assert_eq!(levels, ["low", "high", "max"]);
        assert_eq!(menu.current.as_deref(), Some("high"));
        assert!(session
            .catalog
            .efforts_for(Some("haiku"))
            .choices
            .is_empty());
        let chosen = |effort: &str| Settings {
            effort: Some(effort.into()),
            ..Settings::default()
        };
        for _ in 0..2 {
            send(&mut wire, &mut session, "hi", &chosen("max"), &[])
                .await
                .unwrap();
        }
        let error = send(&mut wire, &mut session, "hi", &chosen("ignored"), &[])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("reasoning effort"), "{error}");
        drop(wire);
        let log = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            log.lines().collect::<Vec<_>>(),
            [
                "initialize",
                "get_settings",
                "get_context_usage",
                "apply_flag_settings",
                "get_settings",
                "set_permission_mode",
                "user",
                "set_permission_mode",
                "user",
                "apply_flag_settings",
                "get_settings",
            ]
        );
    }

    /// A stand-in for Claude that echoes what it is sent, whatever its arguments.
    fn echo_agent(directory: &Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let echo = directory.join("claude");
        std::fs::write(&echo, "#!/bin/sh\nexec cat\n").unwrap();
        std::fs::set_permissions(&echo, std::fs::Permissions::from_mode(0o755)).unwrap();
        echo
    }

    /// Claude asks through AskUserQuestion and ExitPlanMode; answers come back as their input.
    /// A request with suggested rules can be allowed from now on.
    #[tokio::test]
    async fn claude_questions_and_plans_get_their_own_cards() {
        use std::os::unix::fs::PermissionsExt;
        // Echoes the replies back, ignoring Claude's arguments.
        let directory = tempfile::tempdir().unwrap();
        let echo = directory.path().join("claude");
        std::fs::write(&echo, "#!/bin/sh\nexec cat\n").unwrap();
        std::fs::set_permissions(&echo, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut wire = Wire::start(
            Provider::Claude,
            &echo,
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        for input in [
            json!({"type":"control_request","request_id":"q1","request":{"subtype":"can_use_tool",
                "tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which color?",
                "header":"Color","multiSelect":true,"options":[{"label":"Red","description":"Warm"},{"label":"Blue"}]}]}}}),
            json!({"type":"control_request","request_id":"p1","request":{"subtype":"can_use_tool",
                "tool_name":"ExitPlanMode","input":{"plan":"1. Paint it blue"}}}),
            json!({"type":"control_request","request_id":"b1","request":{"subtype":"can_use_tool",
                "tool_name":"Bash","input":{"command":"ls"},"permission_suggestions":[{"type":"addRules",
                "rules":[{"toolName":"Bash","ruleContent":"ls"}],"behavior":"allow","destination":"localSettings"}]}}),
            json!({"type":"control_request","request_id":"q2","request":{"subtype":"can_use_tool",
                "tool_name":"AskUserQuestion","input":{"questions":[{"question":"Proceed?",
                "options":[{"label":"Yes"}]}]}}}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        let prompts: Vec<_> = (0..4)
            .map(|_| match received.try_recv().unwrap() {
                Event::Prompt(prompt) => prompt,
                event => panic!("unexpected {event:?}"),
            })
            .collect();
        assert_eq!(prompts[0].title, "Question from Claude");
        assert_eq!(prompts[0].choices, ["Answer", "Skip"]);
        assert_eq!(prompts[0].questions[0].options, ["Red", "Blue"]);
        assert_eq!(prompts[0].questions[0].descriptions, ["Warm", ""]);
        assert!(prompts[0].questions[0].multiple);
        assert_eq!(prompts[1].title, "Approve Claude's plan?");
        assert_eq!(prompts[1].detail, "1. Paint it blue");
        assert_eq!(prompts[1].choices, ["Approve plan", "Keep planning"]);
        assert_eq!(prompts[2].choices, ["Allow once", "Always allow", "Deny"]);
        // Only the tool request can be allowed without asking; questions and plans cannot.
        let allow: Vec<_> = prompts.iter().map(|prompt| prompt.allow_once).collect();
        assert_eq!(allow, [None, None, Some(0), None]);

        let turn = session.active.as_mut().unwrap();
        let (question, plan) = (prompts[0].id.clone(), prompts[1].id.clone());
        respond(
            &mut wire,
            turn,
            &events,
            question,
            0,
            vec!["Blue".into()],
            false,
        )
        .await
        .unwrap();
        respond(&mut wire, turn, &events, plan, 1, Vec::new(), false)
            .await
            .unwrap();
        respond(
            &mut wire,
            turn,
            &events,
            prompts[2].id.clone(),
            1,
            Vec::new(),
            false,
        )
        .await
        .unwrap();
        // Skip declines a question without answers.
        respond(
            &mut wire,
            turn,
            &events,
            prompts[3].id.clone(),
            1,
            Vec::new(),
            false,
        )
        .await
        .unwrap();
        let mut replies = Vec::new();
        while replies.len() < 4 {
            let reply = wire.read().await.unwrap().unwrap();
            if reply["type"] == "control_response" {
                replies.push(reply["response"]["response"].clone());
            }
        }
        assert_eq!(replies[0]["behavior"], "allow");
        assert_eq!(
            replies[0]["updatedInput"]["answers"],
            json!({"Which color?": "Blue"})
        );
        assert_eq!(replies[1]["behavior"], "deny");
        assert_eq!(replies[2]["behavior"], "allow");
        assert_eq!(
            replies[2]["updatedPermissions"][0]["rules"][0]["ruleContent"],
            "ls"
        );
        assert_eq!(replies[3]["behavior"], "deny");
    }

    /// A subagent's tools nest under its Agent call; its text stays out of the answer.
    #[tokio::test]
    async fn subagent_tools_nest_under_the_agent_call() {
        let mut wire = Wire::start(
            Provider::Claude,
            Path::new("/bin/cat"),
            Path::new("/"),
            None,
            &[],
            Default::default(),
        )
        .unwrap();
        let mut session = Session::new();
        session.active = Some(Turn::default());
        let (events, received) = async_channel::unbounded();
        for input in [
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"agent","name":"Agent",
                "input":{"description":"Find callers","subagent_type":"Explore","prompt":"Find callers of frame"}}]}}),
            json!({"type":"stream_event","parent_tool_use_id":"agent","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Looking"}}}),
            json!({"type":"assistant","parent_tool_use_id":"agent","message":{"id":"s1","content":[
                {"type":"text","text":"Looking"},{"type":"tool_use","id":"read","name":"Grep","input":{"pattern":"frame"}}]}}),
            json!({"type":"user","parent_tool_use_id":"agent","message":{"content":[{"type":"tool_result","tool_use_id":"read","content":"claude.rs"}]}}),
            json!({"type":"assistant","parent_tool_use_id":"unknown","message":{"id":"s2","content":[
                {"type":"tool_use","id":"stray","name":"Bash","input":{}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"agent","content":"One caller."}]}}),
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut works = Vec::new();
        while let Ok(event) = received.recv().await {
            match event {
                Event::Work(work) => works.push((work.id, work.title, work.running, work.parent)),
                Event::Text {
                    text, parent: None, ..
                } => panic!("subagent text reached the answer: {text}"),
                Event::Text { text, parent, .. } => {
                    assert_eq!(
                        (text.as_str(), parent.as_deref()),
                        ("Looking", Some("agent"))
                    );
                }
                _ => {}
            }
        }
        let agent = Some("agent".to_owned());
        assert_eq!(
            works,
            [
                ("agent".into(), "Agent · Find callers".into(), true, None),
                // Its words become the agent's activity, not part of the answer.
                ("agent".into(), "Agent · Find callers".into(), true, None),
                ("read".into(), "Tool · Grep".into(), true, agent.clone()),
                ("read".into(), "Tool · Grep".into(), false, agent),
                ("agent".into(), "Agent · Find callers".into(), false, None),
            ]
        );
    }
}
