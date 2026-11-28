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
];

async fn control(wire: &mut Wire, request: Value) -> Result<Value> {
    let id = wire.id().to_string();
    wire.write(json!({"type":"control_request","request_id":id,"request":request}))
        .await?;
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(frame) = wire.read().await? {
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
            if frame["type"] == "control_request" {
                reject(wire, &frame["request_id"]).await?;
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
    if let Some(model) = settings
        .model
        .as_ref()
        .filter(|model| Some(*model) != session.catalog.models.current.as_ref())
    {
        control(wire, json!({"subtype":"set_model","model":model})).await?;
        session.catalog.models.current = Some(model.clone());
    }
    let mode = settings.access.as_deref().unwrap_or("default");
    let applied = control(wire, json!({"subtype":"set_permission_mode","mode":mode})).await?;
    let reported = str_at(&applied, "mode");
    if !reported.is_empty() && reported != mode && !(mode == "default" && reported == "manual") {
        bail!("Claude did not apply the selected permission mode.");
    }
    session.catalog.access.current = Some(mode.into());
    // Claude reads finished background agents along with this message and may answer
    // them in a turn of their own.
    session.expect_more = !std::mem::take(&mut session.notified).is_empty();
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

async fn reject(wire: &mut Wire, id: &Value) -> Result<()> {
    wire.write(json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"Request unavailable in Flowmux Chat"}})).await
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
        let title = match &asking {
            Some(agent) => format!("Allow {name} · {agent}"),
            None => format!("Allow {name}"),
        };
        return register_prompt(
            turn,
            events,
            frame["request_id"].clone(),
            &title,
            &description,
            vec!["Allow once".into(), "Deny".into()],
            Vec::new(),
            Reply::Claude(input),
        )
        .await;
    }
    match kind {
        "stream_event" => {
            let event = &frame["event"];
            match str_at(event, "type") {
                "message_start" => turn.message_id = str_at(&event["message"], "id").into(),
                "content_block_start" => turn.block_index = event["index"].as_u64().unwrap_or(0),
                "content_block_delta" if event["delta"]["type"] == "text_delta" => {
                    emit(
                        events,
                        Event::Text {
                            id: format!("{}:{}", turn.message_id, event["index"]),
                            kind: TextKind::Answer,
                            text: clip(str_at(&event["delta"], "text"), MAX_DETAIL),
                            append: true,
                        },
                    )
                    .await?;
                }
                _ => {}
            }
        }
        "assistant" => {
            let message = &frame["message"];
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
                    "text" => {
                        emit(
                            events,
                            Event::Text {
                                id: format!("{}:{index}", str_at(message, "id")),
                                kind: TextKind::Answer,
                                text: clip(str_at(block, "text"), MAX_DETAIL),
                                append: false,
                            },
                        )
                        .await?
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
                let Some(work) = turn.work.get_mut(id) else {
                    continue;
                };
                tool_result(work, block);
                let title = work.title.clone();
                emit(events, Event::Work(work.clone())).await?;
                forget(&mut session.subagents, id);
                let content = &block["content"];
                // A read image or a screenshot comes back as base64 image blocks.
                for (index, image) in values(content)
                    .filter(|item| item["type"] == "image" && item["source"]["type"] == "base64")
                    .enumerate()
                {
                    let source = &image["source"];
                    if let Some(path) =
                        images::save(str_at(source, "data"), str_at(source, "media_type"))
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

fn is_agent(block: &Value) -> bool {
    matches!(str_at(block, "name"), "Agent" | "Task")
}

fn tool_work(block: &Value, parent: Option<&str>) -> Work {
    let input = &block["input"];
    let tool = str_at(block, "name");
    let detail = if is_agent(block) {
        format!(
            "{}\n{}",
            str_at(input, "subagent_type"),
            str_at(input, "prompt")
        )
    } else {
        input.to_string()
    };
    Work {
        id: str_at(block, "id").into(),
        title: if is_agent(block) {
            format!("Agent · {}", clip(str_at(input, "description"), 150))
        } else {
            format!("Tool · {tool}")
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
                    diff: String::new(),
                }]
            })
            .unwrap_or_default(),
        check: None,
        parent: parent.map(str::to_owned),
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
            for block in blocks.filter(|block| block["type"] == "tool_use") {
                let work = tool_work(block, Some(parent));
                session.subagents.insert(work.id.clone(), work.clone());
                emit(events, Event::Work(work)).await?;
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

/// Claude reports each agent's lifecycle; a background agent ends with its notification,
/// after which Claude answers in a turn of its own.
async fn task(session: &mut Session, events: &Sender<Event>, frame: &Value) -> Result<()> {
    let id = str_at(frame, "tool_use_id");
    match str_at(frame, "subtype") {
        "task_started" if frame["is_backgrounded"] == true => {
            session.background.insert(id.into());
        }
        "task_progress" if session.background.contains(id) => {
            // The turn that started the agent may have ended and marked its row done.
            if let Some(work) = session.subagents.get_mut(id) {
                work.running = true;
                emit(events, Event::Work(work.clone())).await?;
            }
        }
        "task_notification" if session.background.remove(id) => {
            if let Some(mut work) = session.subagents.remove(id) {
                work.running = false;
                work.failed = str_at(frame, "status") != "completed";
                work.detail = clip(
                    &format!("{}\n{}", work.detail, str_at(frame, "summary")),
                    MAX_DETAIL,
                );
                if session.active.as_ref().is_none_or(|turn| turn.approvals) {
                    session.notified.push(agent_name(&work.title).to_owned());
                }
                emit(events, Event::Work(work)).await?;
            }
            forget(&mut session.subagents, id);
        }
        "status" if frame["status"] == "requesting" => {
            match session.active.as_mut() {
                // Claude answers in the approvals turn, which now ends with its result.
                Some(turn) if turn.approvals => {
                    turn.approvals = false;
                    session.notified.clear();
                }
                Some(_) => {}
                // A waiting message becomes the turn Claude answers.
                None if session.input_pending => {}
                None if !session.notified.is_empty() || session.expect_more => {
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
    /// index 1, then repeats each block alone in an `assistant` frame.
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
        ] {
            frame(&mut wire, &mut session, &events, &input)
                .await
                .unwrap();
        }
        drop(events);
        let mut ids = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Text { id, .. } = event {
                ids.push(id);
            }
        }
        assert_eq!(ids, ["msg_1:1", "msg_1:1"]);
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
                Event::Text { text, .. } => panic!("subagent text reached the answer: {text}"),
                _ => {}
            }
        }
        let agent = Some("agent".to_owned());
        assert_eq!(
            works,
            [
                ("agent".into(), "Agent · Find callers".into(), true, None),
                ("read".into(), "Tool · Grep".into(), true, agent.clone()),
                ("read".into(), "Tool · Grep".into(), false, agent),
                ("agent".into(), "Agent · Find callers".into(), false, None),
            ]
        );
    }
}
