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
        let title = format!("Allow {name}");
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
    // A subagent's tool calls nest under its Agent call. Its text and images stay out of the
    // main answer; the Agent call's result carries its report.
    let parent = frame["parent_tool_use_id"].as_str().map(str::to_owned);
    if parent
        .as_ref()
        .is_some_and(|id| kind == "stream_event" || !turn.work.contains_key(id))
        && kind != "result"
    {
        return Ok(());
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
                    "text" if parent.is_none() => {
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
                        let id = str_at(block, "id");
                        let input = &block["input"];
                        let tool = str_at(block, "name");
                        let (title, detail) = match tool {
                            "Agent" | "Task" => (
                                format!("Agent · {}", clip(str_at(input, "description"), 150)),
                                format!(
                                    "{}\n{}",
                                    str_at(input, "subagent_type"),
                                    str_at(input, "prompt")
                                ),
                            ),
                            _ => (format!("Tool · {tool}"), input.to_string()),
                        };
                        let work = Work {
                            id: id.into(),
                            title,
                            detail: clip(detail.trim(), detail_limit(&parent)),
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
                            parent: parent.clone(),
                        };
                        turn.work.insert(id.into(), work.clone());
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
                let Some(work) = turn.work.get_mut(id) else {
                    continue;
                };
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
                    detail_limit(&work.parent),
                );
                let title = work.title.clone();
                emit(events, Event::Work(work.clone())).await?;
                // A read image or a screenshot comes back as base64 image blocks.
                for (index, image) in values(content)
                    .filter(|_| parent.is_none())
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

/// Subagents can run many tools; their rows keep less detail so the history stays small.
fn detail_limit(parent: &Option<String>) -> usize {
    if parent.is_some() {
        4096
    } else {
        MAX_DETAIL
    }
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
