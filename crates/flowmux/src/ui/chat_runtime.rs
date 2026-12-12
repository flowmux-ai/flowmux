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

/// Finder- and Dock-launched apps get a minimal desktop environment, while shell
/// startup files configure version managers (`PATH`), TLS certificates
/// (`NODE_EXTRA_CA_CERTS`, `NODE_OPTIONS`), and provider settings (such as
/// `GOOGLE_CLOUD_PROJECT`). Terminal tabs run agents through `$SHELL -lic`; read
/// the same login environment once.
static LOGIN_ENV: std::sync::LazyLock<Vec<(String, String)>> =
    std::sync::LazyLock::new(login_shell_env);

const LOGIN_ENV_NUL: &str = "__FLOWMUX_LOGIN_ENV_NUL__";
const LOGIN_ENV_NL: &str = "__FLOWMUX_LOGIN_ENV_NL__";
const LOGIN_ENV_END: &str = "__FLOWMUX_LOGIN_ENV_END__";

fn login_shell_env() -> Vec<(String, String)> {
    use std::io::{Read, Seek};
    let Some(shell) = std::env::var_os("SHELL") else {
        return Vec::new();
    };
    // Use a file so a verbose startup file cannot fill a pipe before wait.
    let Ok(mut output) = tempfile::tempfile() else {
        return Vec::new();
    };
    let Ok(stdout) = output.try_clone() else {
        return Vec::new();
    };
    let dump = format!(
        "/bin/sh -c 'if env -0 >/dev/null 2>&1; then printf \"\\0{LOGIN_ENV_NUL}\\0\"; env -0; printf \"\\0{LOGIN_ENV_END}\\0\"; else printf \"\\n{LOGIN_ENV_NL}\\n\"; env; printf \"\\n{LOGIN_ENV_END}\\n\"; fi'"
    );
    let mut command = std::process::Command::new(shell);
    command
        .args(["-lic", &dump])
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::null());
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("FLOWMUX_") {
            command.env_remove(key);
        }
    }
    let Ok(mut child) = command.spawn() else {
        return Vec::new();
    };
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
                return Vec::new();
            }
            _ => return Vec::new(),
        }
    }
    if output.rewind().is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if output.take(256 * 1024).read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    parse_login_env(&bytes)
}

fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

fn valid_login_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn ignored_login_env_key(key: &str) -> bool {
    key.starts_with("FLOWMUX_")
        || key.starts_with("BASH_FUNC_")
        || matches!(
            key,
            "PWD"
                | "OLDPWD"
                | "SHLVL"
                | "_"
                | "PS1"
                | "PS2"
                | "PS3"
                | "PS4"
                | "PROMPT_COMMAND"
                | "PROMPT"
                | "RPROMPT"
                | "LS_COLORS"
                | "HISTFILE"
                | "HISTSIZE"
                | "HISTFILESIZE"
                | "HISTCONTROL"
                | "TERM"
                | "TERMCAP"
                | "LINES"
                | "COLUMNS"
                | "IFS"
                | "RANDOM"
                | "SECONDS"
                | "LINENO"
                | "SHELLOPTS"
                | "BASHOPTS"
                | "COMP_WORDBREAKS"
                | "CLAUDECODE"
                | "CODEX_THREAD_ID"
                | "CODEX_SESSION_ID"
        )
}

fn parse_login_env(bytes: &[u8]) -> Vec<(String, String)> {
    let nul_start = format!("\0{LOGIN_ENV_NUL}\0");
    let nul_end = format!("\0{LOGIN_ENV_END}\0");
    if let Some(body) = marked_slice(bytes, nul_start.as_bytes(), nul_end.as_bytes()) {
        return parse_env_entries(body.split(|&b| b == 0));
    }
    let nl_start = format!("\n{LOGIN_ENV_NL}\n");
    let nl_end = format!("\n{LOGIN_ENV_END}\n");
    if let Some(body) = marked_slice(bytes, nl_start.as_bytes(), nl_end.as_bytes()) {
        return parse_env_entries(
            body.split(|&b| b == b'\n')
                .map(|line| line.strip_suffix(b"\r").unwrap_or(line)),
        );
    }
    Vec::new()
}

fn marked_slice<'a>(bytes: &'a [u8], start_marker: &[u8], end_marker: &[u8]) -> Option<&'a [u8]> {
    let end = rfind_subslice(bytes, end_marker)?;
    let start = rfind_subslice(&bytes[..end], start_marker)?;
    Some(&bytes[start + start_marker.len()..end])
}

fn parse_env_entries<'a>(entries: impl Iterator<Item = &'a [u8]>) -> Vec<(String, String)> {
    let mut parsed = Vec::new();
    for entry in entries {
        if entry.is_empty() {
            continue;
        }
        let Some(eq) = entry.iter().position(|&b| b == b'=') else {
            continue;
        };
        let (Ok(key), Ok(value)) = (
            std::str::from_utf8(&entry[..eq]),
            std::str::from_utf8(&entry[eq + 1..]),
        ) else {
            continue;
        };
        if !valid_login_env_key(key) || ignored_login_env_key(key) {
            continue;
        }
        parsed.push((key.to_owned(), value.to_owned()));
    }
    parsed
}

fn login_path() -> Option<&'static str> {
    LOGIN_ENV
        .iter()
        .find_map(|(key, value)| (key == "PATH" && !value.is_empty()).then_some(value.as_str()))
}

pub(crate) fn chat_path() -> Option<std::ffi::OsString> {
    let process = std::env::var_os("PATH").unwrap_or_default();
    let existing = match login_path() {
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
    let process = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    merge_environment(
        process,
        &LOGIN_ENV,
        chat_path().and_then(|path| path.into_string().ok()),
    )
}

fn merge_environment(
    process: Vec<(String, String)>,
    login: &[(String, String)],
    path: Option<String>,
) -> Vec<(String, String)> {
    let mut environment: Vec<_> = process
        .into_iter()
        // Pane and window context would be stale for an agent that outlives its tab; the
        // runtime directory still locates this Flowmux's sockets for the chat's CLI calls.
        .filter(|(key, _)| !key.starts_with("FLOWMUX_") || key == "FLOWMUX_RUNTIME_DIR")
        .collect();
    let mut present: std::collections::HashSet<String> =
        environment.iter().map(|(key, _)| key.clone()).collect();
    // Fill missing variables from the login shell without clobbering explicit GUI/test overrides.
    for (key, value) in login {
        if key != "PATH" && !ignored_login_env_key(key) && present.insert(key.clone()) {
            environment.push((key.clone(), value.clone()));
        }
    }
    if let Some(path) = path {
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
        .await
        .map_err(|_| anyhow::anyhow!("The Agent Host did not answer in time"))??;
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
                        skipped_completed: tail.skipped_completed,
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
    fn login_env_ignores_startup_output_and_shell_internals() {
        let output = format!(
            "Last login: today\n\0{LOGIN_ENV_NUL}\0PATH=fake\0\0{LOGIN_ENV_END}\0welcome\n\
             \0{LOGIN_ENV_NUL}\0PATH=/nvm/bin:/usr/bin\0NODE_EXTRA_CA_CERTS=/etc/ssl/certs/ca-certificates.crt\0\
             GOOGLE_CLOUD_PROJECT=my-proj\0PWD=/\0SHLVL=2\0PS1=$ \0FLOWMUX_PANE_ID=stale\0\
             BASH_FUNC_foo%%=() {{ :; }}\0MULTI=line1\nline2\0\0{LOGIN_ENV_END}\0"
        );
        let parsed = parse_login_env(output.as_bytes());
        assert_eq!(
            parsed,
            vec![
                ("PATH".into(), "/nvm/bin:/usr/bin".into()),
                (
                    "NODE_EXTRA_CA_CERTS".into(),
                    "/etc/ssl/certs/ca-certificates.crt".into()
                ),
                ("GOOGLE_CLOUD_PROJECT".into(), "my-proj".into()),
                ("MULTI".into(), "line1\nline2".into()),
            ]
        );
        assert!(parse_login_env(b"no marker\n").is_empty());
    }

    #[test]
    fn login_env_supports_newline_fallback() {
        let output = format!(
            "banner\n{LOGIN_ENV_NL}\nPATH=/usr/bin\nGOOGLE_CLOUD_PROJECT=gcp-1\nnot a key\nPWD=/\n{LOGIN_ENV_END}\n"
        );
        assert_eq!(
            parse_login_env(output.as_bytes()),
            vec![
                ("PATH".into(), "/usr/bin".into()),
                ("GOOGLE_CLOUD_PROJECT".into(), "gcp-1".into()),
            ]
        );
    }

    #[test]
    fn merge_environment_fills_missing_login_vars_without_clobbering_process_env() {
        let process = vec![
            ("PATH".into(), "/usr/bin".into()),
            ("HTTP_PROXY".into(), "http://explicit:8080".into()),
            ("FLOWMUX_PANE_ID".into(), "pane-1".into()),
            ("FLOWMUX_RUNTIME_DIR".into(), "/tmp/rt".into()),
        ];
        let login = vec![
            ("PATH".into(), "/nvm/bin:/usr/bin".into()),
            ("HTTP_PROXY".into(), "http://shell:8080".into()),
            (
                "NODE_EXTRA_CA_CERTS".into(),
                "/etc/ssl/certs/ca-certificates.crt".into(),
            ),
            ("GOOGLE_CLOUD_PROJECT".into(), "proj-1".into()),
            ("PWD".into(), "/".into()),
            ("FLOWMUX_SOCKET_PATH".into(), "/tmp/other.sock".into()),
        ];
        let merged = merge_environment(process, &login, Some("/nvm/bin:/usr/bin".into()));
        let map: std::collections::HashMap<_, _> = merged.into_iter().collect();
        assert_eq!(
            map.get("HTTP_PROXY").map(String::as_str),
            Some("http://explicit:8080")
        );
        assert_eq!(
            map.get("NODE_EXTRA_CA_CERTS").map(String::as_str),
            Some("/etc/ssl/certs/ca-certificates.crt")
        );
        assert_eq!(
            map.get("GOOGLE_CLOUD_PROJECT").map(String::as_str),
            Some("proj-1")
        );
        assert_eq!(
            map.get("PATH").map(String::as_str),
            Some("/nvm/bin:/usr/bin")
        );
        assert_eq!(
            map.get("FLOWMUX_RUNTIME_DIR").map(String::as_str),
            Some("/tmp/rt")
        );
        assert!(!map.contains_key("FLOWMUX_PANE_ID"));
        assert!(!map.contains_key("FLOWMUX_SOCKET_PATH"));
        assert!(!map.contains_key("PWD"));
    }
}
