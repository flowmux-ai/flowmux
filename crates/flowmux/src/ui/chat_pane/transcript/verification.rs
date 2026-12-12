// SPDX-License-Identifier: GPL-3.0-or-later
//! Checks the user runs locally, separate from the commands an agent reports.

use super::{expander, media, pasted_image_path, text_label};
use adw::prelude::*;
use flowmux_core::SurfaceId;
use flowmux_state::chat_history::{Store, Verification};
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::io::{self, Read};
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

const KINDS: &[&str] = &[
    "Build",
    "Unit tests",
    "Integration tests",
    "Runtime",
    "Visual comparison",
    "Other",
];
const VISUAL: u32 = 4;
const LOG_BYTES: usize = 16 * 1024;

pub(super) fn log(text: &str) -> gtk::ScrolledWindow {
    let label = text_label(text);
    label.add_css_class("monospace");
    gtk::ScrolledWindow::builder()
        .child(&label)
        .max_content_height(180)
        .propagate_natural_height(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build()
}

fn evidence(check: Verification) -> gtk::Expander {
    let outcome = match check.exit_code {
        Some(0) => "Exit 0".into(),
        Some(code) => format!("Failed · exit {code}"),
        None => "Incomplete".into(),
    };
    let missing = check.kind == KINDS[VISUAL as usize] && check.images.is_none();
    let note = if missing { " · Missing image" } else { "" };
    let row = expander(&format!(
        "{} · {outcome}{note} · {}",
        check.kind, check.command
    ));
    if check.exit_code != Some(0) || missing {
        if let Some(heading) = row.label_widget() {
            heading.add_css_class("error");
        }
    }
    row.connect_expanded_notify(move |row| {
        if !row.is_expanded() || row.child().is_some() {
            return;
        }
        row.set_child(Some(&details(&check)));
    });
    row
}

fn details(check: &Verification) -> gtk::Box {
    let time = chrono::DateTime::from_timestamp_millis(check.started)
        .map(|stamp| {
            stamp
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default();
    let details = gtk::Box::new(gtk::Orientation::Vertical, 4);
    details.append(&text_label(&format!(
        "{}\n{}\nHEAD at start · {}\n{time} · {} ms",
        check.command,
        check.cwd,
        check.revision.as_deref().unwrap_or("Unavailable"),
        check.elapsed_ms
    )));
    if !check.output.is_empty() {
        details.append(&log(&check.output));
    }
    if let Some(images) = &check.images {
        let pair = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        pair.set_homogeneous(true);
        for (title, id) in ["Before", "After"].into_iter().zip(images) {
            if let Some(path) = pasted_image_path(id) {
                pair.append(&media::media(
                    &path.to_string_lossy(),
                    title,
                    Path::new(&check.cwd),
                ));
            }
        }
        details.append(&pair);
    }
    details
}

/// The conversation owns a running check across transcript rebuilds. GTK may keep
/// widgets alive after their tab closes, so the panel owns cancellation too.
pub(super) struct Panel {
    pub root: gtk::Box,
    verify: gtk::Button,
    last: RefCell<Option<(String, String)>>,
    count: Cell<usize>,
    cancel: RefCell<Option<Arc<AtomicBool>>>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.get_mut() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Panel {
    pub fn new(base: &Path, history: SurfaceId, completed_index: usize) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let verify = gtk::Button::with_label("Verify");
        verify.set_tooltip_text(Some("Run a local check for this turn"));
        verify.add_css_class("flat");
        let review = gtk::Button::with_label("View diff");
        review.add_css_class("flat");
        review.set_tooltip_text(Some("Review current changes in the chat folder"));
        review.set_action_name(Some("chat.review"));
        actions.append(&verify);
        actions.append(&review);
        root.append(&actions);
        let panel = Rc::new(Self {
            root,
            verify,
            last: RefCell::default(),
            count: Cell::new(0),
            cancel: RefCell::default(),
        });
        let base = base.to_owned();
        let weak = Rc::downgrade(&panel);
        panel.verify.connect_clicked(move |button| {
            let Some(panel) = weak.upgrade() else { return };
            let cwd = base.clone();
            let weak = weak.clone();
            confirm(
                button,
                &base,
                panel.last.borrow().as_ref(),
                move |kind, command, paths| {
                    let Some(panel) = weak.upgrade().filter(|p| !p.running()) else {
                        return;
                    };
                    let stop = gtk::Button::with_label("Stop check");
                    let cancel = Arc::new(AtomicBool::new(false));
                    panel.cancel.replace(Some(cancel.clone()));
                    let flag = cancel.clone();
                    stop.connect_clicked(move |stop| {
                        flag.store(true, Ordering::Relaxed);
                        stop.set_sensitive(false);
                    });
                    panel.verify.set_sensitive(false);
                    panel.verify.set_label("Checking…");
                    panel.root.append(&stop);
                    let stop = stop.downgrade();
                    let base = cwd.clone();
                    let weak = weak.clone();
                    glib::spawn_future_local(async move {
                        let result = gtk::gio::spawn_blocking(move || {
                            let check = run(&base, history, kind, command, paths, &cancel)?;
                            let saved = Store::open().and_then(|store| {
                                store.save_verification(history, completed_index, &check)
                            });
                            Ok::<_, anyhow::Error>((check, saved))
                        })
                        .await
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("Check worker stopped")));
                        let Some(panel) = weak.upgrade() else { return };
                        panel.cancel.take();
                        if let Some(stop) = stop.upgrade() {
                            panel.root.remove(&stop);
                        }
                        panel.verify.set_sensitive(true);
                        match result {
                            Ok((_, Ok(saved))) => panel.restore(saved, true),
                            Ok((check, Err(error))) => {
                                panel.root.append(&evidence(check));
                                panel
                                    .root
                                    .append(&text_label(&format!("Result not saved: {error}")));
                            }
                            Err(error) => panel
                                .root
                                .append(&text_label(&format!("Check incomplete: {error}"))),
                        }
                        panel.verify.set_label(if panel.last.borrow().is_some() {
                            "Verify again"
                        } else {
                            "Verify"
                        });
                    });
                },
            );
        });
        panel
    }

    pub fn running(&self) -> bool {
        self.cancel.borrow().is_some()
    }

    pub fn restore(&self, checks: Vec<Verification>, expand_last: bool) {
        // A concurrent save in another window can precede ours. Only append unseen results.
        let total = checks.len();
        for check in checks.into_iter().skip(self.count.get()) {
            self.count.set(self.count.get() + 1);
            self.last
                .replace(Some((check.kind.clone(), check.command.clone())));
            let row = evidence(check);
            row.set_expanded(expand_last && self.count.get() == total);
            self.root.append(&row);
            if !self.running() {
                self.verify.set_label("Verify again");
            }
        }
    }
}

fn confirm(
    button: &gtk::Button,
    base: &Path,
    previous_check: Option<&(String, String)>,
    run: impl Fn(&'static str, String, Option<[String; 2]>) + 'static,
) {
    let dialog = adw::AlertDialog::new(
        Some("Run a local check?"),
        Some(&format!("Runs with your access in {}.\nOnly run trusted programs. The command, last 16 KiB of output and selected images stay in chat history. Avoid secrets.", base.display())),
    );
    let form = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let kind = gtk::DropDown::from_strings(KINDS);
    crate::ui::popover_pos::configure_dropdown(&kind);
    kind.update_property(&[gtk::accessible::Property::Label("Check type")]);
    let command = gtk::Entry::builder()
        .placeholder_text("Command and arguments, e.g. cargo test")
        .max_length(4096)
        .build();
    command.update_property(&[gtk::accessible::Property::Label("Command and arguments")]);
    if let Some((previous, text)) = previous_check {
        kind.set_selected(KINDS.iter().position(|k| *k == previous).unwrap_or(0) as u32);
        command.set_text(text);
    }
    form.append(&kind);
    form.append(&command);
    let before = gtk::Entry::builder()
        .placeholder_text("Before PNG path")
        .build();
    let after = gtk::Entry::builder()
        .placeholder_text("After PNG path")
        .build();
    let pair = gtk::Box::new(gtk::Orientation::Vertical, 6);
    pair.append(&before);
    pair.append(&after);
    before.update_property(&[gtk::accessible::Property::Label("Before PNG path")]);
    after.update_property(&[gtk::accessible::Property::Label("After PNG path")]);
    form.append(&pair);
    pair.set_visible(kind.selected() == VISUAL);
    kind.connect_selected_notify(move |kind| pair.set_visible(kind.selected() == VISUAL));
    dialog.set_extra_child(Some(&form));
    dialog.add_responses(&[("cancel", "Cancel"), ("run", "Run")]);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let validate = glib::clone!(
        #[weak]
        dialog,
        #[weak]
        kind,
        #[weak]
        command,
        #[weak]
        before,
        #[weak]
        after,
        move || {
            let valid = !command.text().trim().is_empty()
                && (kind.selected() != VISUAL
                    || (!before.text().is_empty() && !after.text().is_empty()));
            dialog.set_response_enabled("run", valid);
        }
    );
    validate();
    for field in [&command, &before, &after] {
        let validate = validate.clone();
        field.connect_changed(move |_| validate());
    }
    kind.connect_selected_notify(move |_| validate());
    let Some(owner) = button.root() else { return };
    let owner = owner.downgrade();
    let source = button.downgrade();
    dialog.connect_response(None, move |_, response| {
        // A tab may have been moved out of the window that still shows this dialog.
        if response == "run"
            && source
                .upgrade()
                .and_then(|b| b.root())
                .is_some_and(|window| Some(window) == owner.upgrade())
        {
            let paths = (kind.selected() == VISUAL)
                .then(|| [before.text().to_string(), after.text().to_string()]);
            run(
                KINDS[kind.selected() as usize],
                command.text().to_string(),
                paths,
            );
        }
    });
    dialog.present(Some(button));
}

fn picture(path: &Path) -> anyhow::Result<String> {
    use crate::ui::chat_runtime::{save_pasted_image, MAX_PASTED_BYTES};
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    anyhow::ensure!(file.metadata()?.is_file(), "Expected a PNG file");
    let mut data = Vec::new();
    file.take(MAX_PASTED_BYTES + 1).read_to_end(&mut data)?;
    anyhow::ensure!(
        data.len() as u64 <= MAX_PASTED_BYTES,
        "Each PNG must be at most 5 MiB"
    );
    media::decode_pixels(&media::Pixels::Data(Arc::new(data.clone())), (64, 64))
        .map_err(anyhow::Error::msg)?;
    save_pasted_image(&data)
}

fn run(
    base: &Path,
    history: SurfaceId,
    kind: &str,
    command: String,
    paths: Option<[String; 2]>,
    cancel: &AtomicBool,
) -> anyhow::Result<Verification> {
    use std::os::fd::OwnedFd;
    let args = glib::shell_parse_argv(&command)?;
    let before = paths
        .as_ref()
        .map(|[before, _]| picture(&base.join(before)))
        .transpose()?;
    let mut result = Verification {
        kind: kind.into(),
        cwd: base.display().to_string(),
        command,
        revision: flowmux_vcs::review::checkout_revision(base).ok(),
        started: chrono::Utc::now().timestamp_millis(),
        elapsed_ms: 0,
        exit_code: None,
        output: String::new(),
        images: None,
    };
    anyhow::ensure!(!cancel.load(Ordering::Relaxed), "Check cancelled");
    let start = Instant::now();
    let (mut reader, writer) = UnixStream::pair()?;
    reader.set_read_timeout(Some(Duration::from_millis(100)))?;
    let child = Command::new(&args[0])
        .args(&args[1..])
        // A GUI started from another terminal can inherit that pane's identity.
        // Resolve this chat in this process even when another window was opened last.
        .env_remove("FLOWMUX_PANE_ID")
        .env_remove("FLOWMUX_SURFACE_ID")
        .env_remove("FLOWMUX_TAB_ID")
        .env_remove("FLOWMUX_WORKSPACE_ID")
        .env_remove("FLOWMUX_HOSTED_SHELL")
        .env_remove("FLOWMUX_AGENT_INSTANCE_ID")
        .env_remove("FLOWMUX_AGENT_HOST_EPOCH")
        .env_remove("FLOWMUX_AGENT_PID")
        .env_remove("FLOWMUX_SOCKET")
        .env("FLOWMUX_CHAT_ID", history.to_string())
        .env(
            "FLOWMUX_SOCKET_PATH",
            flowmux_config::paths::runtime_socket_for_pid(std::process::id()),
        )
        .current_dir(base)
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(writer.try_clone()?))
        .stderr(OwnedFd::from(writer))
        .process_group(0)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            result.output = format!("Could not start command: {error}");
            return Ok(result);
        }
    };
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    let mut truncated = false;
    let mut ended = None;
    let mut reason = None;
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(n) => n,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) =>
            {
                0
            }
            Err(error) => {
                reason = Some(error.to_string());
                break;
            }
        };
        output.extend_from_slice(&buffer[..count]);
        if output.len() > LOG_BYTES {
            truncated = true;
            output.drain(..output.len() - LOG_BYTES);
        }
        if let Some(deadline) = ended {
            if count == 0 || Instant::now() >= deadline {
                break;
            }
            continue;
        }
        if cancel.load(Ordering::Relaxed) || start.elapsed() >= Duration::from_secs(3600) {
            reason = Some("Check stopped or timed out".into());
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // A background descendant may keep writing to the command's output.
                ended = Some(Instant::now() + Duration::from_secs(1));
                result.exit_code = status.code();
                if result.exit_code.is_none() {
                    reason = Some(status.to_string());
                }
            }
            Ok(None) if count == 0 => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {}
            Err(error) => {
                reason = Some(error.to_string());
                break;
            }
        }
    }
    if ended.is_none() {
        // Only the process group created for this check, before reaping its leader.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.wait();
    }
    result.elapsed_ms = start.elapsed().as_millis() as u64;
    if truncated {
        result.output.push_str("… (last 16 KiB)\n");
    }
    result
        .output
        .push_str(&String::from_utf8_lossy(&output).replace('\0', "�"));
    if let Some(reason) = reason {
        result.exit_code = None;
        result.output.push_str(&format!("\n{reason}"));
    }
    if let (Some(before), Some([_, after])) = (before, paths) {
        match picture(&base.join(after)) {
            Ok(after) => result.images = Some([before, after]),
            Err(error) => result
                .output
                .push_str(&format!("\nAfter image unavailable: {error}")),
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_bounded_and_arguments_are_not_evaluated() {
        let dir = tempfile::tempdir().unwrap();
        let check = |command: &str| {
            run(
                dir.path(),
                SurfaceId::new(),
                "Runtime",
                command.into(),
                None,
                &AtomicBool::new(false),
            )
            .unwrap()
        };
        let literal = check("/bin/echo '$(touch injected)'");
        assert_eq!(literal.exit_code, Some(0));
        assert!(literal.revision.is_none());
        assert_eq!(literal.output, "$(touch injected)\n");
        assert!(!dir.path().join("injected").exists());
        let missing = check("./no-such-program");
        assert_eq!(missing.exit_code, None);
        assert!(missing.output.contains("Could not start"));
        let long = check("/bin/sh -c 'yes line | head -n 10000; echo end >&2; exit 9'");
        assert_eq!(long.exit_code, Some(9));
        assert!(long.output.starts_with("… (last 16 KiB)"));
        assert!(long.output.len() < LOG_BYTES + 32);
        assert!(long.output.ends_with("end\n"));
    }

    #[test]
    fn stop_reaps_the_running_check() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let marker = dir.path().join("pid");
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                let start = Instant::now();
                while !marker.exists() && start.elapsed() < Duration::from_secs(5) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                cancel.store(true, Ordering::Relaxed);
            });
            run(
                dir.path(),
                SurfaceId::new(),
                "Runtime",
                "/bin/sh -c 'echo $$ > pid; sleep 30'".into(),
                None,
                &cancel,
            )
            .unwrap()
        });
        assert_eq!(result.exit_code, None);
        assert!(result.elapsed_ms < 5000);
        let pid = std::fs::read_to_string(marker)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(!flowmux_procmon::pid_alive(pid));
    }
}
