// SPDX-License-Identifier: GPL-3.0-or-later
//! Cmd -> IPC Request builders (send-key, browser, all verbs).

use super::*;

fn load_request(
    pane: PaneId,
    action: flowmux_ipc::protocol::BrowserLoadAction,
    load: LoadArgs,
) -> Request {
    Request::BrowserLoad {
        pane,
        action,
        timeout_ms: load.timeout_ms,
    }
}

/// Map a `flowmux browser <op>` invocation to its IPC request. Every
/// arm maps 1:1 to an existing `Request::Browser*` variant, so the new
/// namespace and the hidden hyphenated aliases share one handler path.
pub(crate) fn browser_op_to_request(op: BrowserOp) -> anyhow::Result<Request> {
    browser_op_with_context(op, None)
}

fn browser_op_with_context(
    op: BrowserOp,
    context: Option<&flowmux_ipc::agent_host::AgentViewLocation>,
) -> anyhow::Result<Request> {
    let pane_from_env = || {
        context
            .map(|context| context.pane)
            .or_else(super::pane_from_env)
    };
    use flowmux_ipc::protocol::{BrowserLoadAction, BrowserReadQuery};
    let request = match op {
        BrowserOp::Record { .. } => anyhow::bail!("recording requires the CLI capture loop"),
        BrowserOp::Drag {
            pane,
            from_x,
            from_y,
            to_x,
            to_y,
        } => {
            if [from_x, from_y, to_x, to_y]
                .iter()
                .any(|value| !value.is_finite() || *value < 0.0)
            {
                anyhow::bail!("drag coordinates must be finite and nonnegative");
            }
            Request::BrowserDrag {
                pane,
                from: [from_x, from_y],
                to: [to_x, to_y],
            }
        }
        BrowserOp::Pointer { pane, action, x, y } => {
            if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 {
                anyhow::bail!("pointer coordinates must be finite and nonnegative");
            }
            use flowmux_ipc::protocol::BrowserPointerAction as Action;
            let action = match action.as_str() {
                "click" => Action::Click,
                "dblclick" => Action::Dblclick,
                "hover" => Action::Hover,
                _ => anyhow::bail!("unknown pointer action"),
            };
            Request::BrowserPointer { pane, action, x, y }
        }
        BrowserOp::FileChooser { pane, action } => {
            use flowmux_ipc::protocol::BrowserFileChooserAction as Action;
            let action = match action {
                FileChooserAction::Status => Action::Status,
                FileChooserAction::Select { id, paths, root } => Action::Select {
                    root: Some(std::path::absolute(root)?),
                    id,
                    paths: paths
                        .into_iter()
                        .map(std::path::absolute)
                        .collect::<std::io::Result<_>>()?,
                },
                FileChooserAction::Cancel { id } => Action::Cancel { id },
            };
            Request::BrowserFileChooser { pane, action }
        }
        BrowserOp::Dialog { pane, action } => {
            use flowmux_ipc::protocol::BrowserDialogAction as Action;
            let action = match action {
                DialogAction::Status => Action::Status,
                DialogAction::Accept { id, text } => Action::Accept { id, text },
                DialogAction::Dismiss { id } => Action::Dismiss { id },
            };
            Request::BrowserDialog { pane, action }
        }
        BrowserOp::Download { pane, action } => {
            use flowmux_ipc::protocol::BrowserDownloadAction as Action;
            let action = match action {
                DownloadAction::List => Action::List,
                DownloadAction::Cancel { id } => Action::Cancel { id },
                DownloadAction::Directory { path } => Action::Directory {
                    path: std::path::absolute(path)?,
                },
            };
            Request::BrowserDownload { pane, action }
        }
        BrowserOp::Media {
            pane,
            target,
            action,
        } => {
            use flowmux_ipc::protocol::BrowserMediaAction as Action;
            let action = match action {
                MediaAction::Status => Action::Status,
                MediaAction::Play => Action::Play,
                MediaAction::Pause => Action::Pause,
                MediaAction::Seek { seconds } => {
                    if !seconds.is_finite() || seconds < 0.0 {
                        anyhow::bail!("seek seconds must be finite and nonnegative");
                    }
                    Action::Seek(seconds)
                }
                MediaAction::Mute => Action::Mute,
                MediaAction::Unmute => Action::Unmute,
            };
            Request::BrowserMedia {
                pane,
                target,
                action,
            }
        }
        BrowserOp::Open {
            url,
            pane,
            right: _,
            down,
        } => {
            // `--down` splits horizontally; everything else (including the
            // default and `--right`) splits vertically, matching the prior
            // `flowmux browser <url>` behavior.
            let direction = if down {
                SplitDirection::Horizontal
            } else {
                SplitDirection::Vertical
            };
            Request::BrowserOpen {
                url,
                target_pane: pane.or_else(pane_from_env),
                direction,
            }
        }
        BrowserOp::Snapshot { pane, options } => {
            let options = flowmux_ipc::protocol::BrowserInspectOptions {
                role: options.role,
                name: options.name,
                label: options.label,
                text: options.text,
                placeholder: options.placeholder,
                within: options.within,
                exact: options.exact,
                interactive: options.interactive,
                viewport: options.viewport,
                max_nodes: options.max_nodes,
                max_chars: options.max_chars,
                dense: options.dense,
            };
            if options == Default::default() {
                Request::BrowserSnapshot { pane }
            } else {
                Request::BrowserInspect { pane, options }
            }
        }
        BrowserOp::Task {
            pane,
            name,
            step,
            waiting,
            user_action,
        } => Request::BrowserTask {
            pane,
            details: flowmux_ipc::protocol::BrowserTaskDetails {
                name,
                step,
                waiting,
                user_action,
            },
        },
        BrowserOp::Form { pane, fields } => Request::BrowserForm {
            pane,
            fields: serde_json::from_str(&fields).context("invalid form JSON")?,
        },
        BrowserOp::Control { pane, action } => Request::BrowserControl { pane, action },
        BrowserOp::Diagnose { pane } => Request::BrowserDiagnose { pane },
        BrowserOp::Eval { pane, source } => Request::BrowserEval { pane, source },
        BrowserOp::EvalAsync {
            pane,
            body,
            timeout_ms,
        } => Request::BrowserEvalAsync {
            pane,
            body,
            timeout_ms,
        },
        BrowserOp::Navigate { pane, url, load } if load.wait => {
            load_request(pane, BrowserLoadAction::Navigate(url), load)
        }
        BrowserOp::Back { pane, load } if load.wait => {
            load_request(pane, BrowserLoadAction::Back, load)
        }
        BrowserOp::Forward { pane, load } if load.wait => {
            load_request(pane, BrowserLoadAction::Forward, load)
        }
        BrowserOp::Reload { pane, load } if load.wait => {
            load_request(pane, BrowserLoadAction::Reload, load)
        }
        BrowserOp::Navigate { pane, url, .. } => Request::BrowserNavigate { pane, url },
        BrowserOp::Back { pane, .. } => Request::BrowserBack { pane },
        BrowserOp::Forward { pane, .. } => Request::BrowserForward { pane },
        BrowserOp::Reload { pane, .. } => Request::BrowserReload { pane },
        BrowserOp::Url { pane } => Request::BrowserUrl { pane },
        BrowserOp::Title { pane } => Request::BrowserTitle { pane },
        BrowserOp::Click { pane, target } => Request::BrowserClick { pane, target },
        BrowserOp::Fill {
            pane,
            target,
            value,
        } => Request::BrowserFill {
            pane,
            target,
            value,
        },
        BrowserOp::Select {
            pane,
            target,
            value,
        } => Request::BrowserSelect {
            pane,
            target,
            value,
        },
        BrowserOp::Scroll {
            pane,
            pages: Some(pages),
            within,
            ..
        } => {
            anyhow::ensure!(
                pages.is_finite() && pages != 0.0 && pages.abs() <= 100.0,
                "--pages must be a nonzero number of at most 100 viewport heights"
            );
            Request::BrowserScrollPages {
                pane,
                within,
                pages,
            }
        }
        BrowserOp::Scroll {
            pane,
            target: Some(target),
            x: Some(x),
            y: Some(y),
            ..
        } => Request::BrowserScroll { pane, target, x, y },
        BrowserOp::Scroll { .. } => anyhow::bail!("scroll requires REF X Y or --pages N"),
        BrowserOp::Type { pane, text } => Request::BrowserType { pane, text },
        BrowserOp::Press { pane, key } => Request::BrowserPress { pane, key },
        BrowserOp::Text { pane, target } => Request::BrowserText { pane, target },
        BrowserOp::Value { pane, target } => Request::BrowserValue { pane, target },
        BrowserOp::Attr { pane, target, name } => Request::BrowserAttr { pane, target, name },
        BrowserOp::DblClick { pane, target } => Request::BrowserDblClick { pane, target },
        BrowserOp::Hover { pane, target } => Request::BrowserHover { pane, target },
        BrowserOp::Focus { pane, target } => Request::BrowserFocus { pane, target },
        BrowserOp::Blur { pane, target } => Request::BrowserBlur { pane, target },
        BrowserOp::Check { pane, target } => Request::BrowserCheck { pane, target },
        BrowserOp::Uncheck { pane, target } => Request::BrowserUncheck { pane, target },
        BrowserOp::IsVisible { pane, target } => Request::BrowserIsVisible { pane, target },
        BrowserOp::IsEnabled { pane, target } => Request::BrowserIsEnabled { pane, target },
        BrowserOp::IsChecked { pane, target } => Request::BrowserIsChecked { pane, target },
        BrowserOp::Wait {
            pane,
            typed,
            selector,
            text,
            url,
            ready_state,
            js,
            timeout_ms,
            poll_ms,
        } => {
            if timeout_ms == 0 {
                anyhow::bail!("--timeout-ms must be greater than 0");
            }
            if poll_ms == 0 {
                anyhow::bail!("--poll-ms must be greater than 0");
            }
            Request::BrowserWait {
                pane,
                condition: match typed {
                    Some(json) => serde_json::from_str(&json)?,
                    None => browser_wait_condition(selector, text, url, ready_state, js)?,
                },
                timeout_ms,
                poll_ms,
            }
        }
        // The GUI process writes the file; resolve against the caller's cwd.
        BrowserOp::Screenshot {
            pane,
            path,
            full_page,
            element,
        } => Request::BrowserScreenshot {
            pane,
            path: std::path::absolute(path)?,
            full_page,
            element,
        },
        BrowserOp::Count { pane, selector } => Request::BrowserCount { pane, selector },
        BrowserOp::Read {
            pane,
            within,
            offset,
            max_chars,
            links,
        } => Request::BrowserRead {
            pane,
            query: BrowserReadQuery::Read {
                within,
                offset,
                max_chars,
                links,
            },
        },
        BrowserOp::Links {
            pane,
            within,
            matching,
            max,
        } => Request::BrowserRead {
            pane,
            query: BrowserReadQuery::Links {
                within,
                matching,
                max,
            },
        },
        BrowserOp::Grep {
            pane,
            pattern,
            regex,
            ignore_case,
            context,
            max,
            within,
        } => Request::BrowserRead {
            pane,
            query: BrowserReadQuery::Grep {
                within,
                pattern,
                regex,
                ignore_case,
                context,
                max,
            },
        },
        BrowserOp::Query {
            pane,
            selector,
            attrs,
            max,
            within,
        } => Request::BrowserRead {
            pane,
            query: BrowserReadQuery::Query {
                within,
                selector,
                attrs,
                max,
            },
        },
        BrowserOp::Run { .. } => anyhow::bail!("run sends its steps from the CLI"),
        BrowserOp::Options { pane, target } => Request::BrowserRead {
            pane,
            query: BrowserReadQuery::Options { target },
        },
    };
    Ok(request)
}
pub(crate) fn browser_wait_condition(
    selector: Option<String>,
    text: Option<String>,
    url: Option<String>,
    ready_state: Option<String>,
    js: Option<String>,
) -> anyhow::Result<BrowserWaitCondition> {
    let mut conditions = [
        selector.map(BrowserWaitCondition::Selector),
        text.map(BrowserWaitCondition::Text),
        url.map(BrowserWaitCondition::Url),
        ready_state.map(BrowserWaitCondition::ReadyState),
        js.map(BrowserWaitCondition::Js),
    ]
    .into_iter()
    .flatten();

    let Some(condition) = conditions.next() else {
        anyhow::bail!("one wait condition is required");
    };
    if conditions.next().is_some() {
        anyhow::bail!("only one wait condition may be used");
    }
    Ok(condition)
}
pub(crate) fn build_request(cmd: Cmd) -> anyhow::Result<Request> {
    build_request_with_context(cmd, None)
}

pub(crate) fn build_request_with_context(
    cmd: Cmd,
    context: Option<&flowmux_ipc::agent_host::AgentViewLocation>,
) -> anyhow::Result<Request> {
    let resolve_pane = |pane: Option<PaneId>| match context {
        Some(context) => Ok(pane.unwrap_or(context.pane)),
        None => super::resolve_pane(pane),
    };
    let resolve_workspace = |workspace: Option<WorkspaceId>| match context {
        Some(context) => Ok(workspace.unwrap_or(context.workspace)),
        None => super::resolve_workspace(workspace),
    };
    Ok(match cmd {
        Cmd::Ping => Request::Ping,
        Cmd::Ssh { op } => ssh_op_to_request(op)?,
        Cmd::Agents {
            explain: true,
            surface,
        } => Request::AgentExplain { surface },
        Cmd::Tree | Cmd::Agents { .. } | Cmd::SessionName => Request::WorkspaceTree,
        Cmd::Workspace {
            op:
                WorkspaceOp::New {
                    name,
                    root,
                    team,
                    background,
                },
        } => Request::WorkspaceCreate {
            team,
            background,
            name,
            root: std::path::absolute(root.unwrap_or_else(|| PathBuf::from(".")))?,
        },
        Cmd::Workspace {
            op: WorkspaceOp::Ls,
        } => Request::WorkspaceList,
        Cmd::Workspace {
            op: WorkspaceOp::Current,
        } => Request::WorkspaceCurrent,
        Cmd::Workspace {
            op: WorkspaceOp::Focus { workspace },
        } => Request::WorkspaceFocus { workspace },
        Cmd::Notify {
            pane,
            title,
            level,
            body,
        } => Request::Notify {
            pane: pane.or_else(pane_from_env),
            surface: hooks::surface_from_env(),
            title,
            body,
            level: parse_level(&level),
        },
        Cmd::NotifyComplete {
            agent,
            message,
            pane,
        } => {
            let body = message.unwrap_or_else(|| "task complete".to_string());
            Request::Notify {
                pane: pane.or_else(pane_from_env),
                surface: hooks::surface_from_env(),
                title: format!("{agent} ready"),
                body,
                level: NotificationLevel::TurnCompleted,
            }
        }
        Cmd::Notifications { op } => match op {
            NotificationOp::List { unread } => Request::NotificationsList {
                unread_only: unread,
            },
            NotificationOp::Open { id } => Request::NotificationOpen { id },
            NotificationOp::JumpToUnread => Request::NotificationJumpToUnread,
            NotificationOp::MarkRead { id } => Request::NotificationMarkRead { id },
            NotificationOp::Clear => Request::NotificationsClear,
        },
        Cmd::Split { pane, down, .. } => {
            let direction = if down {
                SplitDirection::Horizontal
            } else {
                SplitDirection::Vertical
            };
            Request::PaneSplit { pane, direction }
        }
        Cmd::TeamSpawn {
            pane,
            cwd,
            shell,
            role,
        } => Request::TeamSpawn {
            pane,
            cwd: std::path::absolute(cwd)?,
            shell,
            role,
        },
        Cmd::SendKeys { pane, keys } => Request::PaneSendKeys { pane, keys },
        Cmd::SendKey { pane, key } => Request::PaneSendKeys {
            pane: resolve_pane(pane)?,
            keys: named_key_to_bytes(&key)?,
        },
        Cmd::ReadScreen { pane } => Request::PaneReadScreen {
            pane: resolve_pane(pane)?,
        },
        Cmd::CapturePane { pane } => Request::PaneReadScreen {
            pane: resolve_pane(pane)?,
        },
        Cmd::ListPanes => Request::WorkspaceTree,
        Cmd::SelectPane { pane } => Request::PaneFocus { pane },
        Cmd::ResizePane { pane, ratio } => Request::PaneResize { pane, ratio },
        Cmd::FocusPane { pane } => Request::PaneFocus {
            pane: resolve_pane(pane)?,
        },
        Cmd::ClosePane { pane } => Request::PaneClose {
            pane: resolve_pane(pane)?,
        },
        Cmd::FocusTab { surface, pane } => Request::SurfaceFocus {
            pane: resolve_pane(pane)?,
            surface,
        },
        Cmd::CloseTab { surface, pane } => Request::SurfaceClose {
            pane: resolve_pane(pane)?,
            surface,
        },
        Cmd::NewTab {
            workspace,
            cwd,
            shell,
        } => Request::SurfaceCreate {
            workspace: resolve_workspace(workspace)?,
            cwd,
            shell,
        },
        Cmd::Browser {
            surface,
            task,
            receipt,
            op,
        } => {
            if surface.is_some() && matches!(op, BrowserOp::Open { .. }) {
                anyhow::bail!(
                    "--surface targets an existing browser tab; it cannot be used with open"
                );
            }
            if task.is_some() && matches!(op, BrowserOp::Open { .. }) {
                anyhow::bail!("--task targets an existing tab; it cannot be used with open");
            }
            if receipt.enabled
                && matches!(
                    op,
                    BrowserOp::Open { .. } | BrowserOp::Control { .. } | BrowserOp::Diagnose { .. }
                )
            {
                anyhow::bail!("--receipt requires an action on an existing browser tab");
            }
            let request = if context.is_some() {
                browser_op_with_context(op, context)?
            } else {
                browser_op_to_request(op)?
            };
            let request = if receipt.enabled {
                Request::BrowserReceipt {
                    request: Box::new(request),
                    condition: match receipt.expectation {
                        Some(json) => Some(serde_json::from_str(&json)?),
                        None => receipt
                            .expect_text
                            .map(BrowserWaitCondition::Text)
                            .or_else(|| receipt.expect_url.map(BrowserWaitCondition::Url)),
                    },
                    timeout_ms: receipt.outcome_timeout_ms,
                }
            } else {
                request
            };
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
        Cmd::NotifyStream { .. } => unreachable!("handled before request build"),
        Cmd::TmuxCompat { .. } => unreachable!("handled before request build"),
        Cmd::ClaudeTeams { count, root, args } => Request::ClaudeTeams {
            count,
            args,
            root: std::path::absolute(root.unwrap_or_else(|| PathBuf::from(".")))?,
        },
        Cmd::BrowserSnapshot { pane } => Request::BrowserSnapshot { pane },
        Cmd::BrowserEval { pane, source } => Request::BrowserEval { pane, source },
        Cmd::BrowserNavigate { pane, url } => Request::BrowserNavigate { pane, url },
        Cmd::BrowserBack { pane } => Request::BrowserBack { pane },
        Cmd::BrowserForward { pane } => Request::BrowserForward { pane },
        Cmd::BrowserReload { pane } => Request::BrowserReload { pane },
        Cmd::BrowserUrl { pane } => Request::BrowserUrl { pane },
        Cmd::BrowserTitle { pane } => Request::BrowserTitle { pane },
        Cmd::BrowserClick { pane, target } => Request::BrowserClick { pane, target },
        Cmd::BrowserFill {
            pane,
            target,
            value,
        } => Request::BrowserFill {
            pane,
            target,
            value,
        },
        Cmd::BrowserSelect {
            pane,
            target,
            value,
        } => Request::BrowserSelect {
            pane,
            target,
            value,
        },
        Cmd::BrowserScroll { pane, target, x, y } => Request::BrowserScroll { pane, target, x, y },
        Cmd::BrowserType { pane, text } => Request::BrowserType { pane, text },
        Cmd::BrowserPress { pane, key } => Request::BrowserPress { pane, key },
        Cmd::BrowserText { pane, target } => Request::BrowserText { pane, target },
        Cmd::BrowserValue { pane, target } => Request::BrowserValue { pane, target },
        Cmd::BrowserAttr { pane, target, name } => Request::BrowserAttr { pane, target, name },
        Cmd::ImportCookies { from, domain } => Request::ImportCookies {
            source: from,
            domain,
        },
        Cmd::ListBrowsers => unreachable!("handled before request build"),
        Cmd::Theme { .. } => unreachable!("handled before request build"),
        Cmd::Agent {
            op: AgentOp::Open { instance, pane },
        } => Request::AgentViewOpen {
            instance,
            pane: resolve_pane(pane)?,
            expected_attachment: None,
        },
        Cmd::Agent { .. } => unreachable!("handled before request build"),
        Cmd::Hooks { .. } => unreachable!("handled before request build"),
        Cmd::Doctor => unreachable!("handled before request build"),
        Cmd::Fix => unreachable!("handled before request build"),
        Cmd::PtyTee { .. } => unreachable!("handled before request build"),
        Cmd::Identify { .. } => unreachable!("handled before request build"),
        Cmd::Chat { .. } => unreachable!("handled before request build"),
        Cmd::Capabilities | Cmd::AgentRelay(_) => unreachable!("handled before request build"),
    })
}

fn ssh_op_to_request(op: SshOp) -> anyhow::Result<Request> {
    use flowmux_core::{SshForwardSpec, SshTarget, SshWorkspaceConfig};
    use flowmux_ipc::protocol::SshRequest;
    let request = match op {
        SshOp::Host(args) => {
            use clap::FromArgMatches;
            // Rebuilding the entire CLI here exhausts small thread stacks.
            let command = SshOp::augment_subcommands(
                clap::Command::new("flowmux ssh").arg(
                    clap::Arg::new("json")
                        .long("json")
                        .global(true)
                        .action(clap::ArgAction::SetTrue),
                ),
            );
            let matches = command.try_get_matches_from(
                ["flowmux ssh", "connect"]
                    .into_iter()
                    .map(String::from)
                    .chain(args),
            )?;
            return ssh_op_to_request(SshOp::from_arg_matches(&matches)?);
        }
        SshOp::Connect {
            host,
            cwd,
            name,
            port,
            user,
            identity_file,
            config_file,
            tmux,
            command,
        } => {
            let mut target = SshTarget::parse(&host).map_err(anyhow::Error::msg)?;
            target.user = user.or(target.user);
            target.port = port;
            target.identity_file = identity_file;
            target.config_file = config_file;
            target.validate().map_err(anyhow::Error::msg)?;
            target.identity_file = target.identity_file.map(std::path::absolute).transpose()?;
            target.config_file = target.config_file.map(std::path::absolute).transpose()?;
            let config = SshWorkspaceConfig {
                target,
                cwd,
                tmux,
                forwards: Vec::new(),
            };
            config.validate().map_err(anyhow::Error::msg)?;
            if command.iter().any(|arg| arg.contains('\0')) {
                anyhow::bail!("SSH command contains a NUL byte");
            }
            SshRequest::Create {
                request_id: uuid::Uuid::new_v4(),
                name,
                config,
                command,
            }
        }
        SshOp::Status { workspace }
        | SshOp::Forward {
            op: SshForwardOp::List { workspace },
        } => SshRequest::Status {
            workspace: resolve_workspace(workspace)?,
        },
        SshOp::Reconnect { workspace } => SshRequest::Connect {
            workspace: resolve_workspace(workspace)?,
        },
        SshOp::Disconnect { workspace } => SshRequest::Disconnect {
            workspace: resolve_workspace(workspace)?,
        },
        SshOp::Forward {
            op:
                SshForwardOp::Add {
                    workspace,
                    remote_port,
                    local_port,
                    https,
                },
        } => {
            let spec = SshForwardSpec {
                id: uuid::Uuid::new_v4(),
                remote_port,
                local_port,
                https,
            };
            spec.validate().map_err(anyhow::Error::msg)?;
            SshRequest::ForwardAdd {
                workspace: resolve_workspace(workspace)?,
                spec,
            }
        }
        SshOp::Forward {
            op: SshForwardOp::Remove { workspace, id },
        } => SshRequest::ForwardRemove {
            workspace: resolve_workspace(workspace)?,
            id,
        },
        SshOp::Preview { workspace, id } => SshRequest::Preview {
            workspace: resolve_workspace(workspace)?,
            id,
        },
    };
    Ok(Request::Ssh { request })
}

pub(crate) fn parse_level(s: &str) -> NotificationLevel {
    match s {
        "complete" => NotificationLevel::TurnCompleted,
        "attention" | "needs_input" => NotificationLevel::NeedsInput,
        "error" => NotificationLevel::Error,
        _ => NotificationLevel::Info,
    }
}

#[cfg(test)]
mod ssh_tests {
    use super::*;
    use flowmux_ipc::protocol::SshRequest;

    #[test]
    fn ssh_host_alias_reuses_connect_flags_and_remote_command_parser() {
        let arguments = [
            "alice@devbox",
            "--cwd",
            "/srv/a b",
            "--name",
            "Remote",
            "--port",
            "2222",
            "--user",
            "bob",
            "--identity-file",
            "/tmp/key",
            "--config-file",
            "/tmp/config",
            "--tmux",
            "--",
            "agent",
            "--prompt",
            "a ' literal $(value)",
        ];
        let create = |prefix: &[&str]| {
            let cli = Cli::try_parse_from(prefix.iter().chain(arguments.iter()).copied()).unwrap();
            let Request::Ssh {
                request:
                    SshRequest::Create {
                        config,
                        command,
                        name,
                        ..
                    },
            } = build_request(cli.cmd).unwrap()
            else {
                panic!("SSH create request");
            };
            (config, command, name)
        };
        assert_eq!(
            create(&["flowmux", "ssh"]),
            create(&["flowmux", "ssh", "connect"])
        );
        assert!(build_request(
            Cli::try_parse_from(["flowmux", "ssh", "devbox", "--json"])
                .unwrap()
                .cmd
        )
        .is_ok());
        for arguments in [
            vec!["flowmux", "ssh", "devbox", "--port", "0"],
            vec!["flowmux", "ssh", "devbox", "--cwd", "relative"],
            vec!["flowmux", "ssh", "devbox", "--unknown"],
        ] {
            assert!(build_request(Cli::try_parse_from(arguments).unwrap().cmd).is_err());
        }
    }

    #[test]
    fn ssh_reserved_host_names_require_explicit_connect() {
        for host in [
            "status",
            "reconnect",
            "disconnect",
            "forward",
            "preview",
            "connect",
            "help",
        ] {
            let cli = Cli::try_parse_from(["flowmux", "ssh", "connect", host]).unwrap();
            assert!(matches!(build_request(cli.cmd).unwrap(), Request::Ssh {
                request: SshRequest::Create { config, .. }
            } if config.target.host == host));
        }
        let cli = Cli::try_parse_from(["flowmux", "ssh", "status"]).unwrap();
        assert!(matches!(
            cli.cmd,
            Cmd::Ssh {
                op: SshOp::Status { .. }
            }
        ));
        assert!(Cli::try_parse_from(["flowmux", "ssh", "status", "--port", "22"]).is_err());
    }

    #[test]
    fn ssh_connect_preserves_remote_arguments_and_validates_configuration() {
        let cli = Cli::try_parse_from([
            "flowmux",
            "ssh",
            "connect",
            "alice@devbox",
            "--port",
            "2222",
            "--cwd",
            "/srv/a b",
            "--name",
            "Remote",
            "--config-file",
            "/tmp/ssh config",
            "--identity-file",
            "/tmp/key",
            "--tmux",
            "--",
            "agent",
            "--prompt",
            "keep spaces",
        ])
        .unwrap();
        let Request::Ssh {
            request:
                SshRequest::Create {
                    config,
                    command,
                    name,
                    request_id,
                },
        } = build_request(cli.cmd).unwrap()
        else {
            panic!("SSH create request")
        };
        assert_eq!(config.target.destination(), "alice@devbox");
        assert_eq!(config.target.port, Some(2222));
        assert_eq!(config.cwd.as_deref(), Some("/srv/a b"));
        assert_eq!(config.target.config_file, Some("/tmp/ssh config".into()));
        assert_eq!(config.target.identity_file, Some("/tmp/key".into()));
        assert_eq!(name.as_deref(), Some("Remote"));
        assert!(config.tmux && !request_id.is_nil());
        assert_eq!(command, ["agent", "--prompt", "keep spaces"]);
        for args in [
            vec!["flowmux", "ssh", "connect", "bad host"],
            vec!["flowmux", "ssh", "connect", "devbox", "--port", "0"],
            vec!["flowmux", "ssh", "connect", "devbox", "--cwd", "relative"],
        ] {
            assert!(build_request(Cli::try_parse_from(args).unwrap().cmd).is_err());
        }
    }

    #[test]
    fn ssh_controls_and_forwards_target_the_explicit_workspace() {
        let id = "11111111-1111-1111-1111-111111111111";
        for action in ["status", "reconnect", "disconnect"] {
            let cli = Cli::try_parse_from(["flowmux", "ssh", action, "--workspace", id]).unwrap();
            let Request::Ssh { request } = build_request(cli.cmd).unwrap() else {
                panic!("SSH request")
            };
            let actual = match request {
                SshRequest::Status { workspace }
                | SshRequest::Connect { workspace }
                | SshRequest::Disconnect { workspace } => workspace,
                _ => panic!("SSH control request"),
            };
            assert_eq!(actual.to_string(), id);
        }
        let cli = Cli::try_parse_from([
            "flowmux",
            "ssh",
            "forward",
            "add",
            "--workspace",
            id,
            "--remote-port",
            "3000",
            "--https",
        ])
        .unwrap();
        let Request::Ssh {
            request: SshRequest::ForwardAdd { workspace, spec },
        } = build_request(cli.cmd).unwrap()
        else {
            panic!("forward add request")
        };
        assert_eq!(workspace.to_string(), id);
        assert_eq!(
            (spec.remote_port, spec.local_port, spec.https),
            (3000, None, true)
        );
        let cli =
            Cli::try_parse_from(["flowmux", "ssh", "preview", id, "--workspace", id]).unwrap();
        assert!(matches!(
            build_request(cli.cmd).unwrap(),
            Request::Ssh {
                request: SshRequest::Preview { .. }
            }
        ));
        let cli = Cli::try_parse_from([
            "flowmux",
            "ssh",
            "forward",
            "add",
            "--workspace",
            id,
            "--remote-port",
            "0",
        ])
        .unwrap();
        assert!(build_request(cli.cmd).is_err());
    }
}

#[cfg(test)]
#[test]
fn managed_builders_use_current_context_and_preserve_explicit_targets() {
    let context = flowmux_ipc::agent_host::AgentViewLocation {
        window: uuid::Uuid::new_v4(),
        workspace: WorkspaceId::new(),
        pane: PaneId::new(),
        surface: flowmux_core::SurfaceId::new(),
        visible: false,
    };
    for verb in ["read-screen", "capture-pane", "focus-pane", "close-pane"] {
        let cmd = Cli::try_parse_from(["flowmux", verb]).unwrap().cmd;
        let req = build_request_with_context(cmd, Some(&context)).unwrap();
        let encoded = serde_json::to_value(req).unwrap();
        assert_eq!(encoded["pane"], context.pane.to_string());
        let explicit = PaneId::new();
        let cmd = Cli::try_parse_from(["flowmux", verb, &format!("pane:{explicit}")])
            .unwrap()
            .cmd;
        let req = build_request_with_context(cmd, Some(&context)).unwrap();
        assert_eq!(
            serde_json::to_value(req).unwrap()["pane"],
            explicit.to_string()
        );
    }
    let cmd = Cli::try_parse_from(["flowmux", "browser", "open", "about:blank"])
        .unwrap()
        .cmd;
    assert!(
        matches!(build_request_with_context(cmd, Some(&context)).unwrap(), Request::BrowserOpen { target_pane: Some(pane), .. } if pane == context.pane)
    );
    let cmd = Cli::try_parse_from(["flowmux", "new-tab"]).unwrap().cmd;
    assert!(
        matches!(build_request_with_context(cmd, Some(&context)).unwrap(), Request::SurfaceCreate { workspace, .. } if workspace == context.workspace)
    );
    let instance = flowmux_core::AgentInstanceId::new();
    for explicit in [None, Some(PaneId::new())] {
        let mut args = vec![
            "flowmux".into(),
            "agent".into(),
            "open".into(),
            instance.to_string(),
        ];
        if let Some(pane) = explicit {
            args.extend(["--pane".into(), pane.to_string()]);
        }
        let cmd = Cli::try_parse_from(args).unwrap().cmd;
        let request = build_request_with_context(cmd, Some(&context)).unwrap();
        assert!(request.supports_agent_context());
        assert!(
            matches!(request, Request::AgentViewOpen { instance: actual, pane, expected_attachment: None }
            if actual == instance && pane == explicit.unwrap_or(context.pane))
        );
    }
}
