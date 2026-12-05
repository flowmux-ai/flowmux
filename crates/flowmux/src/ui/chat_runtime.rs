// SPDX-License-Identifier: GPL-3.0-or-later

pub(super) use flowmux_daemon::chat_runtime::*;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// A CLI upgrade or a changed PATH gets a new capability check. Concurrent startup
/// and dialog checks for the same executable share its help output.
#[derive(Default)]
pub(super) struct Availability {
    verified: [tokio::sync::Mutex<Option<Capability>>; Provider::ALL.len()],
}

struct Capability {
    program: PathBuf,
    modified: std::time::SystemTime,
    supported: bool,
    retry_after: Option<std::time::Instant>,
}

impl Availability {
    pub(super) async fn supports(
        self: &std::sync::Arc<Self>,
        runtime: &tokio::runtime::Handle,
        provider: Provider,
    ) -> bool {
        let availability = self.clone();
        runtime
            .spawn(async move { availability.check(provider).await })
            .await
            .unwrap_or(false)
    }

    async fn check(&self, provider: Provider) -> bool {
        let mut verified = self.verified[provider as usize].lock().await;
        let Ok(Some(program)) = tokio::task::spawn_blocking(move || executable(provider)).await
        else {
            return false;
        };
        let modified = std::fs::metadata(&program)
            .and_then(|info| info.modified())
            .ok();
        if let Some(known) = verified.as_ref().filter(|known| {
            known.program == program
                && Some(known.modified) == modified
                && known
                    .retry_after
                    .is_none_or(|retry| std::time::Instant::now() < retry)
        }) {
            return known.supported;
        }
        let result = supports_chat(provider, &program).await;
        let supported = result.unwrap_or(false);
        *verified = modified.map(|modified| Capability {
            program,
            modified,
            supported,
            retry_after: result
                .is_none()
                .then(|| std::time::Instant::now() + Duration::from_secs(30)),
        });
        supported
    }
}

async fn supports_chat(provider: Provider, executable: &std::path::Path) -> Option<bool> {
    let (args, marker): (&[&str], &str) = match provider {
        Provider::Codex => (&["app-server", "--help"], "app-server"),
        Provider::Claude => (&["--help"], "stream-json"),
        Provider::OpenCode => (&["acp", "--help"], "opencode acp"),
        Provider::Gemini => {
            return supported_cli_flag(
                executable,
                &environment(),
                &["--acp", "--experimental-acp"],
            )
            .await
            .map(|_| true);
        }
        Provider::Cline => (&["--help"], "--json"),
        Provider::Antigravity => (&["help", "acp"], "acp"),
    };
    let mut command = Command::new(executable);
    command
        .args(args)
        .current_dir("/")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    if let Some(path) = chat_path() {
        command.env("PATH", path);
    }
    let output = tokio::time::timeout(Duration::from_secs(5), command.output())
        .await
        .ok()?
        .ok()?;
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout).contains(marker)
            || String::from_utf8_lossy(&output.stderr).contains(marker)
    })
}

fn executable(provider: Provider) -> Option<PathBuf> {
    flowmux_cli::hook_install::resolve_agent_binary_on_path(
        match provider {
            Provider::Codex => "codex",
            Provider::Claude => "claude",
            Provider::OpenCode => "opencode",
            Provider::Gemini => "gemini",
            Provider::Cline => "cline",
            Provider::Antigravity => "agy",
        },
        &chat_path()?,
    )
}

/// Finder- and Dock-launched apps get launchd's minimal PATH, while version
/// managers such as nvm add an agent, and the `node` it runs with, only in shell
/// startup files. Terminal tabs run agents through `$SHELL -lic`; read the same PATH.
static LOGIN_PATH: std::sync::LazyLock<Option<std::ffi::OsString>> =
    std::sync::LazyLock::new(login_shell_path);

const LOGIN_PATH_MARKER: &str = "__FLOWMUX_LOGIN_PATH__=";

fn login_shell_path() -> Option<std::ffi::OsString> {
    use std::io::{Read, Seek};
    let shell = std::env::var_os("SHELL")?;
    // Use a file so a verbose startup file cannot fill a pipe before wait.
    let mut output = tempfile::tempfile().ok()?;
    let mut command = std::process::Command::new(shell);
    command
        .args([
            "-lic",
            &format!("printf '\\n{LOGIN_PATH_MARKER}%s\\n' \"$PATH\""),
        ])
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(output.try_clone().ok()?)
        .stderr(Stdio::null());
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("FLOWMUX_") {
            command.env_remove(key);
        }
    }
    let mut child = command.spawn().ok()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            _ => return None,
        }
    }
    output.rewind().ok()?;
    let mut text = String::new();
    output.take(256 * 1024).read_to_string(&mut text).ok()?;
    marked_path(&text).map(Into::into)
}

fn marked_path(output: &str) -> Option<&str> {
    output
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(LOGIN_PATH_MARKER))
        .filter(|path| !path.is_empty())
}

pub(crate) fn chat_path() -> Option<std::ffi::OsString> {
    let process = std::env::var_os("PATH").unwrap_or_default();
    let existing = match LOGIN_PATH.as_deref() {
        Some(login) => std::env::join_paths(
            std::env::split_paths(login).chain(std::env::split_paths(&process)),
        )
        .unwrap_or(process),
        None => process,
    };
    let extra = std::env::var_os("HOME").into_iter().flat_map(|home| {
        let home = PathBuf::from(home);
        [
            home.join(".local/bin"),
            home.join(".cargo/bin"),
            home.join(".opencode/bin"),
        ]
    });
    std::env::join_paths(
        std::env::split_paths(&existing)
            .filter(|path| path.is_absolute())
            .chain(extra)
            .chain([
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/local/bin"),
            ]),
    )
    .ok()
}

pub(super) fn catalog_events(
    runtime: &tokio::runtime::Handle,
    provider: Provider,
    cwd: PathBuf,
) -> async_channel::Receiver<Event> {
    probe_catalog(
        runtime,
        provider,
        executable(provider).unwrap_or_default(),
        cwd,
        environment(),
    )
}

fn environment() -> Vec<(String, String)> {
    let mut environment: Vec<_> = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        // Pane and window context would be stale for an agent that outlives its tab; the
        // runtime directory still locates this Flowmux's sockets for the chat's CLI calls.
        .filter(|(key, _)| !key.starts_with("FLOWMUX_") || key == "FLOWMUX_RUNTIME_DIR")
        .collect();
    if let Some(path) = chat_path().and_then(|path| path.into_string().ok()) {
        environment.retain(|(key, _)| key != "PATH");
        environment.push(("PATH".into(), path));
    }
    environment
}

/// An older Host stores only the selected label. Bind the outgoing reply to its saved
/// request before sending, so a later request with the same provider ID is never marked.
async fn legacy_permission(chat: flowmux_core::SurfaceId, input: &Input) -> Option<(i64, usize)> {
    let Input::Respond {
        id,
        selected,
        automatic: true,
        ..
    } = input
    else {
        return None;
    };
    let request = id.clone();
    match tokio::task::spawn_blocking(move || {
        let Some(store) = flowmux_state::chat_history::Store::existing()? else {
            return Ok(None);
        };
        store.pending_legacy_permission(chat, &request)
    })
    .await
    {
        Ok(Ok(row)) => row.map(|row| (row, *selected)),
        error => {
            tracing::warn!(
                ?error,
                "unable to locate the chat's saved permission request"
            );
            None
        }
    }
}

pub(super) fn hosted(
    runtime: &tokio::runtime::Handle,
    id: flowmux_core::SurfaceId,
    provider: Provider,
    cwd: PathBuf,
    native_id: Option<String>,
    fork: flowmux_daemon::chat_runtime::Fork,
) -> (async_channel::Sender<Input>, async_channel::Receiver<Event>) {
    use flowmux_daemon::agent_host::chat::{Launch, Request, Response, READ_BATCH};
    use flowmux_ipc::agent_host::{ClientRole, HostClient, HostRequest, HostResponse};
    let (tx, input) = async_channel::bounded(16);
    let (output, rx) = async_channel::bounded(128);
    async fn request(client: &HostClient, request: Request) -> anyhow::Result<Response> {
        let response = tokio::time::timeout(
            Duration::from_secs(3),
            client.call(HostRequest::Chat {
                request: serde_json::to_value(request)?,
            }),
        )
        .await??;
        let HostResponse::Chat { response } = response else {
            anyhow::bail!("Unexpected Agent Host chat response");
        };
        Ok(serde_json::from_value(response)?)
    }
    let run = {
        let output = output.clone();
        async move {
            let socket = flowmux_config::paths::agent_host_socket();
            // A tab closed while the Host starts gets no agent: nothing is launched for it.
            let connected = tokio::select! {
                connected = flowmux_cli::agent_host::connect_for_launch(&socket) => connected,
                () = output.closed() => return Ok(()),
            };
            let client = match connected {
                Ok(client) => client,
                // macOS checks a newly installed Host before it first runs, which can
                // outlast the wait a terminal launch allows before it falls back to a
                // tab. A chat has no fallback: keep waiting for the Host it started.
                Err(error)
                    if error
                        .downcast_ref::<flowmux_cli::agent_host::LaunchNotStarted>()
                        .is_some() =>
                {
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
                    loop {
                        if output.is_closed() {
                            return Ok(());
                        }
                        if let Ok(Ok(client)) = tokio::time::timeout(
                            Duration::from_secs(1),
                            HostClient::connect(&socket, ClientRole::Relay),
                        )
                        .await
                        {
                            break client;
                        }
                        if tokio::time::Instant::now() >= deadline {
                            return Err(error);
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                }
                Err(error) => return Err(error),
            };
            let mut launch = Some(Launch {
                provider,
                program: executable(provider).unwrap_or_default(),
                cwd,
                native_id,
                fork_from: fork.from,
                fork_at: fork.at,
                // The chat's own id is its only Flowmux context: `flowmux identify`
                // resolves it to the tab that shows the chat now.
                environment: environment()
                    .into_iter()
                    .chain([("FLOWMUX_CHAT_ID".into(), id.to_string())])
                    .collect(),
            });
            // The tab closed meanwhile: launch nothing, but end a chat the Host already runs
            // for it, as the tab asked when it closed.
            if output.is_closed() {
                let ending = std::iter::from_fn(|| input.try_recv().ok())
                    .find(|next| matches!(next, Input::End | Input::EndAfterTurn));
                if let Some(next) = ending {
                    if let Ok(Response::Attached { .. }) =
                        request(&client, Request::Attach { id, launch: None }).await
                    {
                        let _ = request(&client, Request::Input { id, input: next }).await;
                    }
                }
                return Ok(());
            }
            // A reader that falls behind the Host's retained events attaches
            // again: the saved history up to the Host's mark replaces the transcript.
            let relayed: anyhow::Result<()> = async { 'attach: loop {
                let Response::Attached {
                    mut sequence,
                    through,
                    busy,
                    catalog,
                    settings,
                    usage,
                    elapsed,
                    agents,
                } = request(
                    &client,
                    Request::Attach {
                        id,
                        launch: launch.take(),
                    },
                )
                .await?
                else {
                    output.send(Event::Detached).await?;
                    return Ok(());
                };
                // A long chat shows its latest turns; earlier ones load when asked for.
                let tail = tokio::task::spawn_blocking(move || {
                    flowmux_state::chat_history::Store::existing()?.map_or(
                        Ok(Default::default()),
                        |store| {
                            store.load_tail(
                                id,
                                Some(through),
                                flowmux_state::chat_history::LOADED_TURNS,
                            )
                        },
                    )
                })
                .await??;
                output
                    .send(Event::Attached {
                        records: tail.history.records,
                        skipped: tail.skipped,
                        skipped_spent: tail.skipped_spent,
                        busy,
                        elapsed,
                        native_id: tail.history.native_id,
                        settings,
                    })
                    .await?;
                // The rebuilt transcript ends each turn's agents; those still running go on.
                for work in agents {
                    output.send(Event::Work(work)).await?;
                }
                if let Some(catalog) = catalog {
                    output.send(Event::Ready(*catalog)).await?;
                }
                if let Some((used, window)) = usage {
                    output.send(Event::Usage { used, window }).await?;
                }
                let mut tick = tokio::time::interval(Duration::from_millis(80));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        next = input.recv() => {
                            let Ok(next) = next else { return Ok(()) };
                            let send = matches!(next, Input::Send { .. });
                            let stop = matches!(next, Input::Stop);
                            let steer = matches!(next, Input::Steer { .. });
                            let answered = match &next {
                                Input::Respond { id, .. } => Some(id.clone()),
                                _ => None,
                            };
                            let legacy = legacy_permission(id, &next).await;
                            if let Err(error) = request(&client, Request::Input { id, input: next }).await {
                                if error.downcast_ref::<flowmux_ipc::agent_host::HostRpcError>().is_none() {
                                    return Err(error.context("Could not confirm the chat command; check the saved conversation"));
                                }
                                let detail = format!("{error:#}");
                                output.send(if send { Event::Rejected(detail) }
                                    else if stop { Event::StopFailed(detail) }
                                    else if steer { Event::SteerRejected(detail) }
                                    else if let Some(id) = answered { Event::RespondFailed { id, detail } }
                                    else { Event::Notice(detail) }).await?;
                            } else if let Some((row, selected)) = legacy {
                                let saved = tokio::task::spawn_blocking(move || {
                                    flowmux_state::chat_history::Store::open()?.save_automatic_choice(id, row, selected)
                                }).await;
                                if !matches!(saved, Ok(Ok(()))) {
                                    output.send(Event::Notice("Could not save the automatic approval to chat history.".into())).await?;
                                }
                            }
                        }
                        _ = tick.tick() => {
                            let (next, events, ended) = match request(&client, Request::Read { id, after: sequence }).await? {
                                Response::Events { sequence, events, ended } => (sequence, events, ended),
                                Response::Behind => continue 'attach,
                                _ => anyhow::bail!("Chat session has ended"),
                            };
                            sequence = next;
                            if events.len() == READ_BATCH {
                                tick.reset_immediately();
                            }
                            for event in events { output.send(event).await?; }
                            if ended {
                                output.send(Event::Detached).await?;
                                return Ok(())
                            }
                        }
                        () = output.closed() => return Ok(()),
                    }
                }
            } }.await;
            // The tab is gone. What it asked last, such as ending its chat as it closed, still
            // reaches the Host, which otherwise keeps the chat running.
            if output.is_closed() {
                while let Ok(next) = input.try_recv() {
                    if matches!(next, Input::End | Input::EndAfterTurn) {
                        let _ = request(&client, Request::Input { id, input: next }).await;
                    }
                }
                return Ok(());
            }
            relayed
        }
    };
    runtime.spawn(async move {
        let result: anyhow::Result<()> = run.await;
        if let Err(error) = result {
            let _ = output.send(Event::Offline(format!("{error:#}"))).await;
        }
    });
    (tx, rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_path_ignores_startup_file_output() {
        let output = format!(
            "Last login: today\n{LOGIN_PATH_MARKER}fake\nwelcome\n\n{LOGIN_PATH_MARKER}/nvm/bin:/usr/bin\n"
        );
        assert_eq!(marked_path(&output), Some("/nvm/bin:/usr/bin"));
        assert_eq!(marked_path("no marker\n"), None);
        assert_eq!(marked_path(&format!("{LOGIN_PATH_MARKER}\n")), None);
    }
}
