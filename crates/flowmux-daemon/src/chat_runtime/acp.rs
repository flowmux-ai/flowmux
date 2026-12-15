// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

pub(super) const ANTIGRAVITY_FULL_ACCESS_ID: &str = "full-access";
pub(super) const ANTIGRAVITY_SKIP_PERMISSIONS: &str = "--dangerously-skip-permissions";

pub(super) async fn boot(
    wire: &mut Wire,
    session: &mut Session,
    provider: Provider,
    cwd: &Path,
    native_id: Option<&str>,
) -> Result<()> {
    let initialize = wire.rpc("initialize", json!({
        "protocolVersion":1,"clientCapabilities":{},
        "clientInfo":{"name":"flowmux","title":"Flowmux","version":env!("CARGO_PKG_VERSION")}
    })).await?;
    if initialize["protocolVersion"].as_u64() != Some(1) {
        bail!("This agent requires an unsupported ACP protocol version.");
    }
    session.catalog.images = initialize["agentCapabilities"]["promptCapabilities"]["image"] == true;
    let result = if let Some(id) = native_id {
        if initialize["agentCapabilities"]["loadSession"] != true {
            bail!(
                "This agent cannot resume a saved chat. The conversation remains available here."
            );
        }
        let result = wire
            .rpc(
                "session/load",
                json!({"sessionId":id,"cwd":cwd,"mcpServers":[]}),
            )
            .await?;
        session.key = id.into();
        result
    } else {
        let result = wire
            .rpc("session/new", json!({"cwd":cwd,"mcpServers":[]}))
            .await?;
        session.key = result["sessionId"]
            .as_str()
            .context("Missing ACP session ID")?
            .into();
        result
    };
    update_options(session, provider, &result["configOptions"]);
    if let Some(frame) = wire.commands.take().filter(|frame| {
        frame["params"]["sessionId"]
            .as_str()
            .is_none_or(|id| id == session.key)
    }) {
        update_commands(session, &frame["params"]["update"]);
    }
    if session.model_option.is_none() {
        session.catalog.models = legacy_menu(
            &result["models"],
            "availableModels",
            "currentModelId",
            "modelId",
        );
    }
    if session.access_option.is_none() {
        session.catalog.access =
            legacy_menu(&result["modes"], "availableModes", "currentModeId", "id");
        session.synthetic_full_access = false;
    }
    if provider == Provider::Antigravity {
        *session.catalog.orchestrator = OrchestratorCatalog::from_agy(
            &session.catalog.models,
            &result["models"]["availableModels"],
        );
    }
    ensure_antigravity_full_access(provider, session);
    Ok(())
}

fn ensure_antigravity_full_access(provider: Provider, session: &mut Session) {
    if provider != Provider::Antigravity {
        return;
    }
    if !session.synthetic_full_access && session.catalog.access.choices.iter().any(Choice::elevated)
    {
        return;
    }
    if session.catalog.access.choices.is_empty() {
        session.catalog.access.choices.push(Choice::new(
            "default",
            "Default",
            "Ask before edits and commands, per your permission settings.",
        ));
        session.catalog.access.current = Some("default".into());
    }
    if !session
        .catalog
        .access
        .choices
        .iter()
        .any(|choice| choice.id == ANTIGRAVITY_FULL_ACCESS_ID)
    {
        session.catalog.access.choices.push(Choice::new(
            ANTIGRAVITY_FULL_ACCESS_ID,
            "Full Access",
            "Bypass Antigravity permission prompts for this chat.",
        ));
    }
    session.synthetic_full_access = true;
    if session.antigravity_full_access {
        session.catalog.access.current = Some(ANTIGRAVITY_FULL_ACCESS_ID.into());
    }
}

fn legacy_menu(data: &Value, choices: &str, current: &str, id: &str) -> Menu {
    Menu {
        current: data[current].as_str().map(str::to_owned),
        choices: values(&data[choices])
            .filter_map(|value| {
                let id = value[id].as_str()?;
                Some(Choice::new(
                    id,
                    value["name"].as_str().unwrap_or(id),
                    str_at(value, "description"),
                ))
            })
            .collect(),
    }
}

fn update_commands(session: &mut Session, update: &Value) {
    session.catalog.commands = values(&update["availableCommands"])
        .filter_map(|command| {
            Some(SlashCommand::new(
                command["name"].as_str()?,
                str_at(command, "description"),
                str_at(&command["input"], "hint"),
            ))
        })
        .take(MAX_COMMANDS)
        .collect();
}

impl OrchestratorCatalog {
    fn from_agy(models: &Menu, available: &Value) -> Self {
        let mut roles = Self::default();
        // ACP lists effort variants separately and uses Argon for the Opus planner.
        for (family, planner, executor) in [
            ("gemini-4-hydrogen", "", true),
            ("gemini-4-neon", "gemini-pro-orchestrator-neon", true),
            ("gemini-4-carbon", "gemini-pro-orchestrator", false),
            ("claude-opus-", "gemini-pro-orchestrator-argon", false),
            ("claude-sonnet-", "", true),
        ] {
            for model in models.choices.iter().filter(|m| m.id.starts_with(family)) {
                let mut menu = Menu::default();
                for variant in values(available) {
                    let name = str_at(variant, "name");
                    let Some(effort) = name
                        .strip_prefix(&model.label)
                        .and_then(|s| s.strip_prefix(" ("))
                        .and_then(|s| s.strip_suffix(')'))
                    else {
                        continue;
                    };
                    if effort.eq_ignore_ascii_case("high") {
                        menu.current = Some(name.into());
                    }
                    menu.choices.push(Choice::new(name, effort, ""));
                }
                if menu.choices.is_empty() {
                    continue;
                }
                menu.choices
                    .sort_by_key(|c| match c.label.to_ascii_lowercase().as_str() {
                        "none" => 0,
                        "low" => 1,
                        "medium" => 2,
                        "high" => 3,
                        "xhigh" => 4,
                        _ => 5,
                    });
                if menu.current.is_none() {
                    menu.current = menu.choices.last().map(|c| c.id.clone());
                }
                if models.choices.iter().any(|m| m.id == planner) {
                    roles
                        .planners
                        .choices
                        .push(Choice::new(planner, &model.label, ""));
                    roles.efforts.insert(planner.into(), menu.clone());
                }
                if executor {
                    roles.executors.choices.push(model.clone());
                    roles.efforts.insert(model.id.clone(), menu);
                }
            }
        }
        if roles.planners.choices.is_empty() || roles.executors.choices.is_empty() {
            return Self::default();
        }
        roles.planners.current = models.current.clone().filter(|id| {
            roles.efforts.contains_key(id) && id.starts_with("gemini-pro-orchestrator")
        });
        roles
    }

    pub(super) fn accepts(&self, model: Option<&str>, roles: &Orchestrator) -> bool {
        let matches = |choice: &Choice, value: &str| {
            self.efforts
                .get(&choice.id)
                .is_some_and(|menu| valid_choice(menu, Some(value)))
        };
        self.planners
            .choices
            .iter()
            .any(|c| Some(c.id.as_str()) == model && matches(c, &roles.planner))
            && self
                .executors
                .choices
                .iter()
                .any(|c| matches(c, &roles.executor))
    }
}

// agy ACP can start on a different model from the one saved by the CLI.
pub(super) async fn antigravity_default(catalog: &mut Catalog, environment: &[(String, String)]) {
    let Some((_, home)) = environment.iter().find(|(key, _)| key == "HOME") else {
        return;
    };
    let path = Path::new(home).join(".gemini/antigravity-cli/settings.json");
    let Ok(bytes) = tokio::fs::read(path).await else {
        return;
    };
    let Ok(settings) = serde_json::from_slice::<Value>(&bytes) else {
        return;
    };
    let saved_model = catalog.models.choices.iter().find(|choice| {
        catalog.model_efforts.contains_key(&choice.id)
            && (settings["model"] == choice.label || settings["model"] == choice.id)
    });
    let roles = &mut catalog.orchestrator;
    if let Some(choice) = saved_model {
        roles.planners.current = Some(choice.id.clone());
    }
    for (key, menu) in [
        ("planner", &mut roles.planners),
        ("executor", &mut roles.executors),
    ] {
        let Some(saved) = settings["orchestrator"][key].as_str() else {
            continue;
        };
        for choice in &menu.choices {
            let Some(efforts) = roles.efforts.get_mut(&choice.id) else {
                continue;
            };
            if valid_choice(efforts, Some(saved)) {
                menu.current = Some(choice.id.clone());
                efforts.current = Some(saved.to_owned());
                break;
            }
        }
    }
    if saved_model.is_some() {
        catalog.models.current.clone_from(&roles.planners.current);
    }
}

fn update_options(session: &mut Session, provider: Provider, options: &Value) {
    for config in values(options) {
        let Some(id) = config["id"].as_str() else {
            continue;
        };
        let choices = values(&config["options"])
            .flat_map(|choice| {
                if choice["options"].is_array() {
                    values(&choice["options"]).collect::<Vec<_>>()
                } else {
                    vec![choice]
                }
            })
            .filter_map(|choice| {
                let value = choice["value"].as_str()?;
                Some(Choice::new(
                    value,
                    choice["name"].as_str().unwrap_or(value),
                    str_at(choice, "description"),
                ))
            })
            .collect::<Vec<_>>();
        if choices.is_empty() {
            continue;
        }
        let menu = Menu {
            choices,
            current: config["currentValue"].as_str().map(str::to_owned),
        };
        match str_at(config, "category") {
            "model" => {
                session.model_option = Some(id.into());
                // agy reports thought_level for the active model only. Orchestrators manage it themselves.
                if provider == Provider::Antigravity {
                    session.catalog.model_efforts = menu
                        .choices
                        .iter()
                        .filter(|choice| choice.id.starts_with("gemini-pro-orchestrator"))
                        .map(|choice| (choice.id.clone(), Menu::default()))
                        .collect();
                }
                session.catalog.models = menu;
            }
            "mode" => {
                session.access_option = Some(id.into());
                session.catalog.access = menu;
                session.synthetic_full_access = false;
            }
            "thought_level" | "model_config"
                if session.effort_option.as_deref().is_none_or(|old| old == id) =>
            {
                session.effort_option = Some(id.into());
                session.catalog.efforts = menu;
            }
            _ => {}
        }
    }
    ensure_antigravity_full_access(provider, session);
}

pub(super) async fn send(
    wire: &mut Wire,
    session: &mut Session,
    provider: Provider,
    text: &str,
    settings: &Settings,
    paths: &[PathBuf],
) -> Result<u64> {
    let prompt = content(text, paths).await?;
    for (value, option, current, method, field) in [
        (
            &settings.model,
            session.model_option.clone(),
            session.catalog.models.current.clone(),
            "session/set_model",
            "modelId",
        ),
        (
            &settings.access,
            session.access_option.clone(),
            session.catalog.access.current.clone(),
            "session/set_mode",
            "modeId",
        ),
        (
            &settings.effort,
            session.effort_option.clone(),
            session.catalog.efforts.current.clone(),
            "",
            "",
        ),
    ] {
        let Some(value) = value
            .as_ref()
            .filter(|value| Some(*value) != current.as_ref())
        else {
            continue;
        };
        if let Some(option) = option {
            let response = wire
                .rpc(
                    "session/set_config_option",
                    json!({
                        "sessionId":session.key,"configId":option,"value":value,
                    }),
                )
                .await?;
            update_options(session, provider, &response["configOptions"]);
            let effective = if session.model_option.as_ref() == Some(&option) {
                &session.catalog.models.current
            } else if session.access_option.as_ref() == Some(&option) {
                &session.catalog.access.current
            } else {
                &session.catalog.efforts.current
            };
            if effective.as_ref() != Some(value) {
                bail!("The agent did not apply {}", option);
            }
        } else if !method.is_empty() {
            // Effort has no method of its own; without the agent's option it is left as is.
            let mut params = json!({"sessionId":session.key});
            params[field] = json!(value);
            wire.rpc(method, params).await?;
            match field {
                "modelId" => session.catalog.models.current = Some(value.clone()),
                "modeId" => session.catalog.access.current = Some(value.clone()),
                _ => {}
            }
        }
    }
    if let Some(current) = &session.catalog.access.current {
        let elevated = session
            .catalog
            .access
            .choices
            .iter()
            .find(|choice| &choice.id == current)
            .is_some_and(Choice::elevated);
        if elevated && !settings.confirmed_access {
            bail!("Confirm the agent's current access mode or choose a less permissive mode.");
        }
    }
    wire.request(
        "session/prompt",
        json!({"sessionId":session.key,"prompt":prompt}),
    )
    .await
}

async fn content(text: &str, paths: &[PathBuf]) -> Result<Vec<Value>> {
    let mut prompt = Vec::new();
    if !text.trim().is_empty() || paths.is_empty() {
        prompt.push(json!({"type":"text","text":text}));
    }
    for path in paths {
        let data = images::encode_input(path).await?;
        prompt.push(json!({"type":"image","mimeType":"image/png","data":data}));
    }
    Ok(prompt)
}

/// Sends a message for Antigravity's running turn as a prompt of its own; `frame` reports
/// whether the agent took it.
pub(super) async fn steer(
    wire: &mut Wire,
    key: &str,
    turn: &mut Turn,
    message: Message,
    paths: &[PathBuf],
) -> Result<()> {
    let prompt = content(&message.text, paths).await?;
    let request = wire
        .request("session/prompt", json!({"sessionId":key,"prompt":prompt}))
        .await?;
    turn.steer = Some((request, message));
    Ok(())
}

pub(super) async fn frame(
    wire: &mut Wire,
    session: &mut Session,
    provider: Provider,
    events: &Sender<Event>,
    frame: &Value,
) -> Result<()> {
    let params = &frame["params"];
    let matches = params["sessionId"]
        .as_str()
        .is_none_or(|id| id == session.key);
    let method = str_at(frame, "method");
    if !matches {
        if frame.get("id").is_some() && !method.is_empty() {
            wire.unsupported(&frame["id"]).await?;
        }
        return Ok(());
    }
    let update = &params["update"];
    match str_at(update, "sessionUpdate") {
        "config_option_update" => {
            update_options(session, provider, &update["configOptions"]);
            emit(events, Event::Ready(session.catalog.clone())).await?;
        }
        "available_commands_update" => {
            update_commands(session, update);
            emit(events, Event::Ready(session.catalog.clone())).await?;
        }
        "current_mode_update" => {
            if !(session.antigravity_full_access && session.synthetic_full_access) {
                session.catalog.access.current =
                    update["currentModeId"].as_str().map(str::to_owned);
            }
            ensure_antigravity_full_access(provider, session);
            emit(events, Event::Ready(session.catalog.clone())).await?;
        }
        "usage_update" => {
            if let (Some(used), Some(window)) = (update["used"].as_u64(), update["size"].as_u64()) {
                if window > 0 {
                    emit(events, Event::Usage { used, window }).await?;
                }
            }
        }
        _ => {}
    }
    let Some(turn) = session.active.as_mut() else {
        if !method.is_empty() && frame.get("id").is_some() {
            wire.unsupported(&frame["id"]).await?;
        }
        return Ok(());
    };
    if method.is_empty() {
        let id = frame["id"].as_u64();
        // A steer Antigravity refuses, such as while it waits for an answer, gets an error
        // and the running request goes on.
        if let Some((_, message)) = turn.steer.take_if(|(steer, _)| Some(*steer) == id) {
            let steered = match response(frame) {
                Ok(_) => Event::Steered { message },
                Err(error) => Event::SteerRejected(error.to_string()),
            };
            return emit(events, steered).await;
        }
        if id == turn.request {
            let steer = turn.steer.take();
            let ended = response(frame);
            // Antigravity ends the running request at once to take a steered message, and
            // answers both under the steer's request: the turn goes on there.
            if let (Some((request, message)), Ok("end_turn")) = (
                steer.clone(),
                ended.as_ref().map(|result| str_at(result, "stopReason")),
            ) {
                turn.request = Some(request);
                return emit(events, Event::Steered { message }).await;
            }
            if steer.is_some() {
                let refusal = "The turn ended before the agent took this message.";
                emit(events, Event::SteerRejected(refusal.into())).await?;
            }
            match ended {
                Ok(result) => {
                    let reason = str_at(&result, "stopReason");
                    let status = if turn.stop || reason == "cancelled" {
                        "Stopped"
                    } else if reason == "refusal" {
                        "Failed"
                    } else {
                        "Completed"
                    };
                    let detail = match reason {
                        "max_tokens" => Some("The agent reached its output limit.".into()),
                        "max_turn_requests" => Some("The agent reached its request limit.".into()),
                        "refusal" => Some("The agent declined to continue.".into()),
                        _ => None,
                    };
                    settle(session, events, status, detail).await?;
                }
                Err(error) => settle(session, events, "Failed", Some(error.to_string())).await?,
            }
        }
    } else if method == "session/request_permission" {
        turn.acp_text = None;
        let call = &params["toolCall"];
        let detail = if call["rawInput"].is_null() {
            turn.work
                .get(str_at(call, "toolCallId"))
                .map(|work| work.detail.clone())
                .unwrap_or_default()
        } else {
            format!("{}\n{}", str_at(call, "title"), call["rawInput"])
        };
        let options: Vec<_> = values(&params["options"])
            .filter(|choice| {
                let kind = str_at(choice, "kind");
                (matches!(kind, "reject_once" | "reject_always")
                    || (kind == "allow_once" && !detail.is_empty()))
                    && choice["optionId"].is_string()
            })
            .collect();
        if options.is_empty() {
            return wire.write(json!({"jsonrpc":"2.0","id":frame["id"],"result":{"outcome":{"outcome":"cancelled"}}})).await;
        }
        let labels = options
            .iter()
            .map(|option| str_at(option, "name").to_owned())
            .collect();
        let ids = options
            .iter()
            .map(|option| str_at(option, "optionId").to_owned())
            .collect();
        let allow_once = options
            .iter()
            .position(|option| str_at(option, "kind") == "allow_once");
        register_prompt(
            turn,
            events,
            frame["id"].clone(),
            "Agent permission request",
            &detail,
            labels,
            Vec::new(),
            allow_once,
            Reply::Acp(ids),
        )
        .await?;
    } else if method == "session/update" {
        match str_at(update, "sessionUpdate") {
            "agent_message_chunk" if update["content"]["type"] == "image" => {
                let image = &update["content"];
                if let Some(path) =
                    images::save(turn, str_at(image, "data"), str_at(image, "mimeType"))
                {
                    // Text after the image starts below it.
                    turn.acp_text = None;
                    turn.acp_next_text += 1;
                    let id = format!("image:acp:{}", turn.acp_next_text);
                    images::show(turn, events, id, "Image", &path).await?;
                }
            }
            "agent_message_chunk" | "agent_thought_chunk" => {
                let text = str_at(&update["content"], "text");
                if !text.is_empty() {
                    let kind = if update["sessionUpdate"] == "agent_thought_chunk" {
                        TextKind::Reasoning
                    } else {
                        TextKind::Answer
                    };
                    let index = match turn.acp_text {
                        Some((previous, index)) if previous == kind => index,
                        _ => {
                            turn.acp_next_text += 1;
                            turn.acp_text = Some((kind, turn.acp_next_text));
                            turn.acp_next_text
                        }
                    };
                    let id = format!("acp:{index}");
                    emit_text(events, &id, kind, text).await?;
                }
            }
            "tool_call" | "tool_call_update" => {
                let id = str_at(update, "toolCallId");
                if id.is_empty() {
                    return Ok(());
                }
                if !turn.work.contains_key(id) {
                    turn.acp_text = None;
                }
                let work = turn.work.entry(id.into()).or_insert_with(|| Work {
                    id: id.into(),
                    title: "Tool".into(),
                    running: true,
                    ..Default::default()
                });
                work.read |= matches!(str_at(update, "kind"), "read" | "search" | "list");
                if let Some(title) = update["title"].as_str() {
                    work.title = clip(title, 200);
                }
                match str_at(update, "status") {
                    "failed" => {
                        work.running = false;
                        work.failed = true;
                    }
                    "completed" => work.running = false,
                    _ => {}
                }
                let mut detail = Vec::new();
                if !update["rawInput"].is_null() {
                    detail.push(update["rawInput"].to_string());
                }
                for content in values(&update["content"]).take(100) {
                    match str_at(content, "type") {
                        "content" => detail.push(str_at(&content["content"], "text").into()),
                        "diff" => {
                            let path = str_at(content, "path");
                            if !path.is_empty() {
                                let new = str_at(content, "newText");
                                // No old text: the agent made the file.
                                let diff = if content["oldText"].is_null() {
                                    super::created_diff(new)
                                } else {
                                    super::file_diff(str_at(content, "oldText"), new)
                                };
                                let diff = clip(&diff, 8192);
                                let change = Change {
                                    path: path.into(),
                                    diff,
                                };
                                if let Some(index) =
                                    work.changes.iter().position(|value| value.path == path)
                                {
                                    work.changes[index] = change;
                                } else {
                                    work.changes.push(change);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if !detail.is_empty() {
                    let detail = detail.join("\n");
                    if work.detail.is_empty() || detail.starts_with(&work.detail) {
                        work.detail = clip(&detail, MAX_DETAIL);
                    } else if !work.detail.ends_with(&detail) {
                        work.detail = clip(&format!("{}\n{detail}", work.detail), MAX_DETAIL);
                    }
                }
                let (running, title) = (work.running, work.title.clone());
                emit(events, Event::Work(work.clone())).await?;
                // Updates repeat the content, so images wait for the finished call.
                if !running {
                    for (index, content) in values(&update["content"])
                        .filter(|content| {
                            content["type"] == "content" && content["content"]["type"] == "image"
                        })
                        .enumerate()
                    {
                        let image = &content["content"];
                        if let Some(path) =
                            images::save(turn, str_at(image, "data"), str_at(image, "mimeType"))
                        {
                            let id = format!("image:{id}:{index}");
                            images::show(turn, events, id, &title, &path).await?;
                        }
                    }
                }
            }
            "plan" => {
                turn.acp_text = None;
                let steps = values(&update["entries"])
                    .map(|step| (str_at(step, "status"), str_at(step, "content")));
                emit(events, Event::Work(plan_row(steps))).await?;
            }
            _ => {}
        }
    } else if frame.get("id").is_some() {
        wire.unsupported(&frame["id"]).await?;
    }
    Ok(())
}

/// Keep relay events bounded even when an agent emits its entire answer in one update.
async fn emit_text(events: &Sender<Event>, id: &str, kind: TextKind, mut text: &str) -> Result<()> {
    while !text.is_empty() {
        let (piece, rest) = text.split_at(text.floor_char_boundary(MAX_DETAIL));
        emit(
            events,
            Event::Text {
                id: id.into(),
                kind,
                text: piece.into(),
                append: true,
                parent: None,
            },
        )
        .await?;
        text = rest;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Antigravity ends the running request to take a steered message and goes on under the
    /// steer's request; a steer it refuses leaves the turn on its own request.
    #[tokio::test]
    async fn a_steered_prompt_carries_the_turn_on_and_a_refused_one_leaves_it() {
        let mut wire = Wire::start_cat(Provider::Antigravity);
        let mut session = Session::new();
        session.key = "s".into();
        let (events, received) = async_channel::unbounded();
        let message = Message {
            text: "more".into(),
            images: Vec::new(),
        };
        session.active = Some(Turn {
            request: Some(2),
            steer: Some((3, message.clone())),
            ..Turn::default()
        });
        for (id, body, request, steer) in [
            (
                3,
                json!({"error":{"code":-32603,"message":"busy"}}),
                Some(2),
                None,
            ),
            (
                2,
                json!({"result":{"stopReason":"end_turn"}}),
                Some(4),
                None,
            ),
            (
                4,
                json!({"result":{"stopReason":"end_turn"}}),
                None,
                None::<u64>,
            ),
        ] {
            let mut reply = body;
            reply["id"] = json!(id);
            frame(
                &mut wire,
                &mut session,
                Provider::Antigravity,
                &events,
                &reply,
            )
            .await
            .unwrap();
            assert_eq!(
                session.active.as_ref().and_then(|turn| turn.request),
                request
            );
            assert_eq!(
                session
                    .active
                    .as_ref()
                    .and_then(|turn| turn.steer.as_ref().map(|steer| steer.0)),
                steer
            );
            // After the refusal, the message is steered again under a new request.
            if id == 3 {
                session.active.as_mut().unwrap().steer = Some((4, message.clone()));
            }
        }
        drop(events);
        let mut seen = Vec::new();
        while let Ok(event) = received.recv().await {
            seen.push(match event {
                Event::SteerRejected(error) => format!("rejected {error}"),
                Event::Steered { message } => format!("steered {}", message.text),
                Event::Finished { status, .. } => status,
                other => format!("{other:?}"),
            });
        }
        assert_eq!(seen, ["rejected busy", "steered more", "Completed"]);
    }

    /// A permission request is allowed once only by its option of kind `allow_once`: never
    /// by one that keeps allowing, nor by a rejecting option the agent named "Allow".
    #[tokio::test]
    async fn only_an_allow_once_option_allows_a_permission_request_once() {
        let mut wire = Wire::start_cat(Provider::Gemini);
        let mut session = Session::new();
        session.key = "s".into();
        let (events, received) = async_channel::unbounded();
        let ask = |id: u64, options: Value| {
            json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{
                "sessionId":"s","toolCall":{"toolCallId":"call","title":"Run ls",
                "rawInput":{"command":"ls"}},"options":options}})
        };
        for request in [
            ask(
                1,
                json!([
                    {"optionId":"always","name":"Always allow","kind":"allow_always"},
                    {"optionId":"once","name":"Allow once","kind":"allow_once"},
                    {"optionId":"no","name":"Reject","kind":"reject_once"}
                ]),
            ),
            ask(
                2,
                json!([
                    {"optionId":"always","name":"Always allow","kind":"allow_always"},
                    {"optionId":"no","name":"Allow","kind":"reject_once"}
                ]),
            ),
        ] {
            session.active = Some(Turn::default());
            frame(&mut wire, &mut session, Provider::Gemini, &events, &request)
                .await
                .unwrap();
        }
        drop(events);
        let mut prompts = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Prompt(prompt) = event {
                prompts.push((prompt.choices, prompt.allow_once, prompt.allow_marked));
            }
        }
        assert_eq!(
            prompts,
            [
                (
                    vec!["Allow once".to_owned(), "Reject".into()],
                    Some(0),
                    true
                ),
                (vec!["Allow".to_owned()], None, true),
            ]
        );
    }

    /// A permission request whose detail exceeds `MAX_DETAIL` (such as writing a large file)
    /// still offers `allow_once` with a clipped preview, while an empty detail still omits it.
    #[tokio::test]
    async fn large_permission_request_keeps_allow_once_and_clips_detail() {
        let mut wire = Wire::start_cat(Provider::Antigravity);
        let mut session = Session::new();
        session.key = "s".into();
        let (events, received) = async_channel::unbounded();
        let big = "x".repeat(MAX_DETAIL + 512);
        let options = json!([
            {"optionId":"once","name":"Allow","kind":"allow_once"},
            {"optionId":"no","name":"Deny","kind":"reject_once"}
        ]);

        // 1. Oversized rawInput directly on session/request_permission.
        session.active = Some(Turn::default());
        let direct = json!({"jsonrpc":"2.0","id":1,"method":"session/request_permission","params":{
            "sessionId":"s",
            "toolCall":{"toolCallId":"c1","title":"File big.dart","rawInput":{"Content":big}},
            "options":options
        }});
        frame(
            &mut wire,
            &mut session,
            Provider::Antigravity,
            &events,
            &direct,
        )
        .await
        .unwrap();

        // 2. Fallback to turn.work detail that was already clipped with the truncation suffix.
        session.active = Some(Turn::default());
        let update = json!({"jsonrpc":"2.0","method":"session/update","params":{
            "sessionId":"s",
            "update":{"sessionUpdate":"tool_call","toolCallId":"c2","title":"File big.dart",
                "status":"in_progress","rawInput":{"Content":big}}
        }});
        let fallback = json!({"jsonrpc":"2.0","id":2,"method":"session/request_permission","params":{
            "sessionId":"s",
            "toolCall":{"toolCallId":"c2","title":"File big.dart"},
            "options":options
        }});
        frame(
            &mut wire,
            &mut session,
            Provider::Antigravity,
            &events,
            &update,
        )
        .await
        .unwrap();
        frame(
            &mut wire,
            &mut session,
            Provider::Antigravity,
            &events,
            &fallback,
        )
        .await
        .unwrap();

        // 3. Empty detail still refuses allow_once.
        session.active = Some(Turn::default());
        let empty = json!({"jsonrpc":"2.0","id":3,"method":"session/request_permission","params":{
            "sessionId":"s",
            "toolCall":{"toolCallId":"c3","title":"Unknown"},
            "options":options
        }});
        frame(
            &mut wire,
            &mut session,
            Provider::Antigravity,
            &events,
            &empty,
        )
        .await
        .unwrap();

        drop(events);
        let mut prompts = Vec::new();
        while let Ok(event) = received.recv().await {
            if let Event::Prompt(prompt) = event {
                prompts.push(prompt);
            }
        }
        assert_eq!(prompts.len(), 3);
        for prompt in &prompts[..2] {
            assert_eq!(prompt.choices, ["Allow", "Deny"]);
            assert_eq!(prompt.allow_once, Some(0));
            assert!(prompt.allow_marked);
            assert!(prompt.detail.ends_with("\n… (truncated)"));
        }
        assert_eq!(prompts[2].choices, ["Deny"]);
        assert_eq!(prompts[2].allow_once, None);
        assert!(prompts[2].allow_marked);
    }

    #[tokio::test]
    async fn one_large_acp_update_preserves_the_entire_utf8_answer() {
        let (events, received) = async_channel::unbounded();
        let original = format!("{}한글", "a".repeat(MAX_DETAIL - 1));
        emit_text(&events, "acp:1", TextKind::Answer, &original)
            .await
            .unwrap();
        let mut answer = String::new();
        while let Ok(Event::Text {
            id, text, append, ..
        }) = received.try_recv()
        {
            assert_eq!(id, "acp:1");
            assert!(append && text.len() <= MAX_DETAIL);
            answer.push_str(&text);
        }
        assert_eq!(answer, original);
    }

    #[test]
    fn reported_commands_keep_one_line_descriptions_and_input_hints() {
        let mut session = Session::new();
        update_commands(
            &mut session,
            &json!({"availableCommands":[
                {"name":"review","description":"review changes\nmore detail","input":{"hint":"[commit|branch]"}},
                {"name":"init","description":"guided AGENTS.md setup"},
                {"description":"missing name"}
            ]}),
        );
        let commands = &session.catalog.commands;
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0].description, "review changes");
        assert_eq!(commands[0].hint, "[commit|branch]");
        assert_eq!(commands[1].hint, "");
    }

    #[tokio::test]
    async fn antigravity_orchestrators_use_the_saved_model_without_an_effort() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".gemini/antigravity-cli");
        std::fs::create_dir_all(&dir).unwrap();
        let environment = [("HOME".into(), home.path().display().to_string())];
        let mut session = Session::new();
        update_options(
            &mut session,
            Provider::Antigravity,
            &json!([
                {"id":"model","category":"model","currentValue":"gemini-4-neon","options":[
                    {"value":"gemini-4-neon","name":"Gemini 4 Neon"},
                    {"value":"gemini-4-carbon","name":"Gemini 4 Carbon"},
                    {"value":"gemini-pro-orchestrator","name":"Orchestrator (Carbon)"},
                    {"value":"gemini-pro-orchestrator-neon","name":"Orchestrator (Neon)"}
                ]},
                {"id":"thought_level","category":"thought_level","currentValue":"high",
                 "options":[{"value":"high","name":"High"}]}
            ]),
        );
        let catalog = &mut session.catalog;
        for (saved, expected) in [
            ("unavailable", "gemini-4-neon"),
            ("Orchestrator (Neon)", "gemini-pro-orchestrator-neon"),
            ("gemini-pro-orchestrator", "gemini-pro-orchestrator"),
        ] {
            std::fs::write(
                dir.join("settings.json"),
                json!({"model":saved}).to_string(),
            )
            .unwrap();
            antigravity_default(catalog, &environment).await;
            assert_eq!(catalog.models.current.as_deref(), Some(expected));
            assert_eq!(
                catalog.efforts_for(Some(expected)).choices.is_empty(),
                saved != "unavailable"
            );
        }
        assert_eq!(catalog.efforts_for(Some("gemini-4-neon")).choices.len(), 1);
        *catalog.orchestrator = OrchestratorCatalog::from_agy(
            &catalog.models,
            &json!([
                {"name":"Gemini 4 Carbon (High)"},{"name":"Gemini 4 Carbon (Low)"},
                {"name":"Gemini 4 Neon (XHigh)"},{"name":"Gemini 4 Neon (High)"}
            ]),
        );
        std::fs::write(dir.join("settings.json"),json!({
            "model":"Orchestrator (Neon)",
            "orchestrator":{"planner":"Gemini 4 Carbon (Low)","executor":"Gemini 4 Neon (XHigh)"}
        }).to_string()).unwrap();
        antigravity_default(catalog, &environment).await;
        assert_eq!(
            catalog.models.current.as_deref(),
            Some("gemini-pro-orchestrator")
        );
        for (id, expected) in [
            ("gemini-pro-orchestrator", "Gemini 4 Carbon (Low)"),
            ("gemini-4-neon", "Gemini 4 Neon (XHigh)"),
            ("gemini-pro-orchestrator-neon", "Gemini 4 Neon (High)"),
        ] {
            assert_eq!(
                catalog.orchestrator.efforts[id].current.as_deref(),
                Some(expected)
            );
        }
    }

    #[test]
    fn antigravity_adds_full_access_and_preserves_it_across_option_updates() {
        let modes = json!([{
            "id": "mode",
            "category": "mode",
            "currentValue": "default",
            "options": [
                {"value": "default", "name": "Default"},
                {"value": "accept-edits", "name": "Accept edits"},
                {"value": "auto", "name": "Auto"},
                {"value": "plan", "name": "Plan"}
            ]
        }]);
        let mut session = Session::new();
        update_options(&mut session, Provider::Antigravity, &modes);
        assert!(session.synthetic_full_access);
        assert_eq!(session.catalog.access.current.as_deref(), Some("default"));
        assert!(session
            .catalog
            .access
            .choices
            .iter()
            .any(|choice| choice.id == ANTIGRAVITY_FULL_ACCESS_ID && choice.elevated()));

        // A model-only config update keeps the synthetic Full Access option intact.
        update_options(
            &mut session,
            Provider::Antigravity,
            &json!([{
                "id": "model",
                "category": "model",
                "currentValue": "m1",
                "options": [{"value": "m1", "name": "Model 1"}]
            }]),
        );
        assert!(session.synthetic_full_access);
        assert_eq!(
            session
                .catalog
                .access
                .choices
                .iter()
                .filter(|choice| choice.id == ANTIGRAVITY_FULL_ACCESS_ID)
                .count(),
            1
        );

        // While running with --dangerously-skip-permissions, server mode updates keep Full Access current.
        session.antigravity_full_access = true;
        update_options(&mut session, Provider::Antigravity, &modes);
        assert!(session.synthetic_full_access);
        assert_eq!(
            session.catalog.access.current.as_deref(),
            Some(ANTIGRAVITY_FULL_ACCESS_ID)
        );

        // If the server natively advertises an elevated mode, do not add a duplicate.
        session.antigravity_full_access = false;
        update_options(
            &mut session,
            Provider::Antigravity,
            &json!([{
                "id": "mode",
                "category": "mode",
                "currentValue": "default",
                "options": [
                    {"value": "default", "name": "Default"},
                    {"value": "bypassPermissions", "name": "Bypass permissions"}
                ]
            }]),
        );
        assert!(!session.synthetic_full_access);
        assert!(!session
            .catalog
            .access
            .choices
            .iter()
            .any(|choice| choice.id == ANTIGRAVITY_FULL_ACCESS_ID));

        // Other ACP providers do not receive the Antigravity-specific Full Access entry.
        let mut other = Session::new();
        update_options(&mut other, Provider::Gemini, &modes);
        assert!(!other.synthetic_full_access);
        assert!(!other
            .catalog
            .access
            .choices
            .iter()
            .any(|choice| choice.id == ANTIGRAVITY_FULL_ACCESS_ID));
    }
}
