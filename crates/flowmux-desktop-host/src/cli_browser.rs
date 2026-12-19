// SPDX-License-Identifier: GPL-3.0-or-later
//! Desktop CLI, using the same browser request and result shapes as flowmuxctl.
use super::*;
use serde::Serialize;

#[derive(clap::Args)]
pub(super) struct Receipt {
    /// Include observed events and the result of a page condition.
    #[arg(long = "receipt", global = true)]
    pub(super) enabled: bool,
    #[arg(
        long,
        global = true,
        requires = "enabled",
        conflicts_with = "expect_url"
    )]
    expect_text: Option<String>,
    #[arg(long, global = true, requires = "enabled")]
    expect_url: Option<String>,
    /// Typed page condition (JSON).
    #[arg(long="expect",global=true,requires="enabled",conflicts_with_all=["expect_text","expect_url"])]
    expectation: Option<String>,
    #[arg(long,global=true,default_value_t=5000,value_parser=clap::value_parser!(u64).range(1..=60000))]
    outcome_timeout_ms: u64,
}

#[derive(clap::Args, Serialize)]
pub(super) struct InspectArgs {
    /// Omit duplicate Markdown and per-element selectors from the returned JSON.
    /// Complete refs, page text, states and frame/shadow paths are retained.
    #[arg(long)]
    compact: bool,
    /// Compact output plus shorter refs, only non-default states as a list, control
    /// values/options and scroll position; --max-chars counts only printed data.
    #[arg(long, conflicts_with = "compact")]
    dense: bool,
    #[arg(long)]
    role: Option<String>,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    label: Option<String>,
    #[arg(long)]
    text: Option<String>,
    #[arg(long)]
    placeholder: Option<String>,
    /// Restrict to descendants of a ref from the previous snapshot.
    #[arg(long)]
    within: Option<String>,
    #[arg(long)]
    exact: bool,
    #[arg(long)]
    interactive: bool,
    #[arg(long)]
    viewport: bool,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=2000))]
    max_nodes: Option<u32>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1024..=262144))]
    max_chars: Option<u32>,
}

#[derive(Subcommand, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", content = "seconds")]
pub(super) enum Media {
    Status,
    Play,
    Pause,
    Seek { seconds: f64 },
    Mute,
    Unmute,
}

#[derive(clap::Args, Serialize)]
pub(super) struct Load {
    #[arg(long)]
    wait: bool,
    #[arg(long,requires="wait",default_value_t=15000,value_parser=clap::value_parser!(u64).range(1..=120000))]
    timeout_ms: u64,
}

#[derive(Subcommand, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum DialogAction {
    Status,
    Accept {
        id: String,
        #[arg(long)]
        text: Option<String>,
    },
    Dismiss {
        id: String,
    },
}

#[derive(Subcommand, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum FileChooserAction {
    Status,
    Select {
        id: String,
        #[arg(required = true, num_args = 1..)]
        paths: Vec<PathBuf>,
        /// Explicit directory scope for files provided to the page (symlinks cannot escape it).
        #[arg(long)]
        root: PathBuf,
    },
    Cancel {
        id: String,
    },
}

#[derive(Subcommand, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum DownloadAction {
    List,
    Cancel {
        id: u64,
    },
    /// Set an existing directory for subsequent downloads in this tab.
    Directory {
        path: PathBuf,
    },
}

#[derive(Subcommand, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum Op {
    /// Run 1 to 20 browser steps as JSON argument arrays, or "-" for stdin.
    Run {
        pane: String,
        steps: String,
    },
    /// Record the visible page to an MP4 file with ffmpeg (libx264) on PATH.
    Record {
        pane: String,
        path: PathBuf,
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(1..=60))]
        seconds: u64,
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..=10))]
        fps: u32,
    },
    /// Reserve, hand off or end a browser task. Only the user can resume it.
    Control {
        pane: String,
        #[arg(value_parser=["start","status","handoff","pause","stop","finish"])]
        action: String,
    },
    /// Update task details. Use an empty string to clear an individual field.
    Task {
        pane: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        step: Option<String>,
        #[arg(long)]
        waiting: Option<String>,
        #[arg(long)]
        user_action: Option<String>,
    },
    /// Inspect the active browser backend, task, recent events and input readiness.
    Diagnose {
        pane: String,
    },
    /// Inspect or respond to an alert, confirmation or prompt in this tab.
    Dialog {
        pane: String,
        #[command(subcommand)]
        action: DialogAction,
    },
    /// Inspect or answer the page's pending file chooser.
    FileChooser {
        pane: String,
        #[command(subcommand)]
        action: FileChooserAction,
    },
    /// Inspect downloads, cancel one, or choose this tab's download directory.
    Download {
        pane: String,
        #[command(subcommand)]
        action: DownloadAction,
    },
    Screenshot {
        pane: String,
        path: PathBuf,
        #[arg(long)]
        full_page: bool,
        #[arg(long, conflicts_with = "full_page")]
        element: Option<String>,
    },
    Form {
        pane: String,
        fields: String,
    },
    Media {
        pane: String,
        target: String,
        #[command(subcommand)]
        action: Media,
    },
    Drag {
        pane: String,
        #[arg(allow_hyphen_values = true)]
        from_x: f64,
        #[arg(allow_hyphen_values = true)]
        from_y: f64,
        #[arg(allow_hyphen_values = true)]
        to_x: f64,
        #[arg(allow_hyphen_values = true)]
        to_y: f64,
    },
    /// Send native pointer input at CSS viewport coordinates (click, dblclick, hover).
    Pointer {
        pane: String,
        #[arg(value_parser = ["click", "dblclick", "hover"])]
        action: String,
        #[arg(allow_hyphen_values = true)]
        x: f64,
        #[arg(allow_hyphen_values = true)]
        y: f64,
    },

    Open {
        url: String,
        #[arg(long, env = "FLOWMUX_PANE_ID")]
        pane: Option<String>,
        #[arg(long, conflicts_with = "down")]
        right: bool,
        #[arg(long)]
        down: bool,
    },
    /// Take a JSON snapshot of the page. Markdown tree + refs map; the
    /// live DOM is never modified.
    #[command(visible_alias = "find")]
    Snapshot {
        pane: String,
        #[command(flatten)]
        options: InspectArgs,
    },

    Navigate {
        pane: String,
        #[command(flatten)]
        #[serde(flatten)]
        load: Load,
        url: String,
    },
    Back {
        pane: String,
        #[command(flatten)]
        #[serde(flatten)]
        load: Load,
    },
    Forward {
        pane: String,
        #[command(flatten)]
        #[serde(flatten)]
        load: Load,
    },
    Reload {
        pane: String,
        #[command(flatten)]
        #[serde(flatten)]
        load: Load,
    },
    Url {
        pane: String,
    },
    Title {
        pane: String,
    },
    /// Evaluate JavaScript in the page and print its string value.
    Eval {
        pane: String,
        source: String,
    },
    /// Run an async JS function body (use return for its result); `-` reads it from stdin.
    EvalAsync {
        pane: String,
        body: String,
        #[arg(long, default_value_t = 10_000, value_parser = clap::value_parser!(u32).range(1..=300_000))]
        timeout_ms: u32,
    },
    Click {
        pane: String,
        target: String,
    },
    /// Fill an input/textarea by ref id with `value`.
    Fill {
        pane: String,
        target: String,
        value: String,
    },
    /// Select a `<select>` option by value or visible text.
    Select {
        pane: String,
        target: String,
        value: String,
    },
    /// Scroll an element into view, then offset the viewport by (x, y), or
    /// scroll by viewport heights with --pages.
    Scroll {
        pane: String,
        #[arg(required_unless_present = "pages")]
        target: Option<String>,
        #[arg(allow_negative_numbers = true, required_unless_present = "pages")]
        x: Option<i32>,
        #[arg(allow_negative_numbers = true, required_unless_present = "pages")]
        y: Option<i32>,
        /// Viewport heights to scroll; negative scrolls up. Replaces REF X Y.
        #[arg(long, allow_hyphen_values = true, conflicts_with_all = ["target", "x", "y"])]
        pages: Option<f64>,
        /// With --pages, scroll this ref's nearest scroll container instead of the page.
        #[arg(long, requires = "pages")]
        within: Option<String>,
    },
    /// Type literal text into the active element of a browser pane.
    Type {
        pane: String,
        text: String,
    },
    /// Press a single named key (Enter, Tab, ArrowDown, …).
    Press {
        pane: String,
        key: String,
    },
    /// Read innerText of an element.
    Text {
        pane: String,
        target: String,
    },
    /// Read .value of an input/textarea/select.
    Value {
        pane: String,
        target: String,
    },
    /// Read an attribute (`href`, `id`, `class`, …) of an element.
    Attr {
        pane: String,
        target: String,
        name: String,
    },
    /// Double-click an element by ref id.
    #[command(name = "dblclick")]
    DblClick {
        pane: String,
        target: String,
    },
    /// Hover the pointer over an element by ref id.
    Hover {
        pane: String,
        target: String,
    },
    /// Focus an element by ref id.
    Focus {
        pane: String,
        target: String,
    },
    /// Blur (unfocus) an element by ref id.
    Blur {
        pane: String,
        target: String,
    },
    /// Check a checkbox/radio by ref id.
    Check {
        pane: String,
        target: String,
    },
    /// Uncheck a checkbox by ref id.
    Uncheck {
        pane: String,
        target: String,
    },
    /// Print `true`/`false` for an element's visibility.
    IsVisible {
        pane: String,
        target: String,
    },
    /// Print `true`/`false` for whether an element is enabled.
    IsEnabled {
        pane: String,
        target: String,
    },
    /// Print `true`/`false` for whether a checkbox/radio is checked.
    IsChecked {
        pane: String,
        target: String,
    },
    /// Poll until a page condition is true. Network-idle waits are not supported.
    #[command(group(
        clap::ArgGroup::new("condition")
            .required(true)
            .args(["selector", "text", "url", "ready_state", "js", "typed"])
    ))]
    Wait {
        pane: String,
        /// Typed condition JSON (same format as --expect).
        #[arg(long = "condition")]
        typed: Option<String>,
        /// CSS selector that must resolve to at least one element.
        #[arg(long)]
        selector: Option<String>,
        /// Text that must appear in document.body.innerText.
        #[arg(long)]
        text: Option<String>,
        /// Substring that must appear in location.href.
        #[arg(long)]
        url: Option<String>,
        /// Required document.readyState value (loading, interactive, complete).
        #[arg(long)]
        ready_state: Option<String>,
        /// Poll a synchronous JavaScript predicate in the page.
        #[arg(long)]
        js: Option<String>,
        /// Maximum wait time in milliseconds.
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
        /// Poll interval in milliseconds.
        #[arg(long, default_value_t = 100)]
        poll_ms: u64,
    },

    Count {
        pane: String,
        selector: String,
    },
    /// Read rendered page text as Markdown-like lines, in chunks. Read-only:
    /// it does not replace snapshot refs.
    Read {
        pane: String,
        /// Read only inside this ref from the latest snapshot.
        #[arg(long)]
        within: Option<String>,
        /// Start offset; use a previous result's `next_offset`.
        #[arg(long, default_value_t = 0)]
        offset: u32,
        #[arg(long, default_value_t = 16_000, value_parser = clap::value_parser!(u32).range(256..=262_144))]
        max_chars: u32,
        /// Write links as [text](absolute URL).
        #[arg(long)]
        links: bool,
    },
    /// List visible links with their text and absolute URLs.
    Links {
        pane: String,
        #[arg(long)]
        within: Option<String>,
        /// Keep links whose text or URL contains this text (case-insensitive).
        #[arg(long = "match")]
        matching: Option<String>,
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..=2000))]
        max: u32,
    },
    /// Search rendered page text by line; match offsets work with `read --offset`.
    Grep {
        pane: String,
        #[arg(allow_hyphen_values = true)]
        pattern: String,
        /// Treat the pattern as a JavaScript regular expression.
        #[arg(long)]
        regex: bool,
        #[arg(long, short = 'i')]
        ignore_case: bool,
        /// Lines of context before and after each match.
        #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=10))]
        context: u32,
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=500))]
        max: u32,
        #[arg(long)]
        within: Option<String>,
    },
    /// List elements matching a CSS selector with their text and chosen attributes.
    Query {
        pane: String,
        selector: String,
        /// Comma-separated attributes; `value` and `href` read the live properties.
        #[arg(long, value_delimiter = ',')]
        attrs: Vec<String>,
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(1..=1000))]
        max: u32,
        #[arg(long)]
        within: Option<String>,
    },
    /// List the options of a select, a datalist input or a listbox ref.
    Options {
        pane: String,
        target: String,
    },
}

impl Op {
    pub fn compact(&self) -> bool {
        matches!(self,Self::Snapshot{options,..} if options.compact || options.dense)
    }
    pub fn packet(
        &self,
        surface: Option<&str>,
        task: Option<uuid::Uuid>,
        receipt: Receipt,
    ) -> Result<Value> {
        ensure!(
            !matches!(self, Self::Run { .. } | Self::Record { .. }),
            "Run and record are local CLI operations"
        );
        let mut q = serde_json::to_value(self)?;
        let op = q.as_object_mut().unwrap().remove("op").unwrap();
        let name = op.as_str().unwrap();
        ensure!(
            !receipt.enabled || !matches!(name, "control" | "task" | "open" | "diagnose"),
            "--receipt requires a browser action"
        );
        if name == "open" {
            ensure!(task.is_none(), "--task cannot target browser open");
            ensure!(surface.is_none(), "--surface cannot target browser open");
            let from = q["pane"].as_str().map(key);
            return Ok(
                json!({"verb":"browser_open","target_pane":from,"url":q["url"],"direction":if q["down"]==true {"horizontal"}else{"vertical"}}),
            );
        }
        let pane = key(q["pane"].as_str().unwrap()).to_owned();
        q["pane"] = json!(pane);
        match name {
            "task" => {
                q.as_object_mut().unwrap().remove("pane");
                q = json!({"verb":"browser_task","pane":pane,"details":q});
            }
            "navigate" | "forward" | "back" | "reload" if q["wait"] == true => {
                let action = match name {
                    "navigate" => json!({"Navigate":q["url"]}),
                    "forward" => json!("Forward"),
                    "back" => json!("Back"),
                    _ => json!("Reload"),
                };
                q = json!({"verb":"browser_load","pane":pane,"action":action,"timeout_ms":q["timeout_ms"]});
            }
            "drag" => {
                q = json!({"verb":"browser_drag","pane":pane,"from":[q["from_x"],q["from_y"]],"to":[q["to_x"],q["to_y"]]})
            }
            "form" => {
                let fields: Value = serde_json::from_str(q["fields"].as_str().unwrap())
                    .context("Invalid form JSON")?;
                q = json!({"verb":"browser_form","pane":pane,"fields":fields});
            }
            "media" => {
                if q["action"]["op"] == "seek" {
                    q["action"]["seconds"] = q["action"]["seconds"]["seconds"].take();
                }
                q["verb"] = json!("browser_media");
            }
            "download" if q["action"]["op"] == "directory" => {
                q["verb"] = json!("browser_download");
                q["action"]["path"] = json!(std::path::absolute(
                    q["action"]["path"]
                        .as_str()
                        .context("Expected a local path")?
                )?);
            }
            "file_chooser" if q["action"]["op"] == "select" => {
                q["verb"] = json!("browser_file_chooser");
                let action = &mut q["action"];
                action["root"] = json!(std::path::absolute(
                    action["root"].as_str().context("Expected a local path")?
                )?);
                for path in action["paths"].as_array_mut().into_iter().flatten() {
                    *path = json!(std::path::absolute(
                        path.as_str().context("Expected a local path")?
                    )?);
                }
            }
            "screenshot" => {
                q["verb"] = json!("browser_screenshot");
                q["path"] = json!(std::path::absolute(
                    q["path"].as_str().context("Expected a local path")?
                )?);
            }
            "snapshot" => {
                q["options"].as_object_mut().unwrap().remove("compact");
                q["verb"] = json!("browser_inspect")
            }
            "read" | "links" | "grep" | "query" | "options" => {
                q.as_object_mut().unwrap().remove("pane");
                q["op"] = op;
                q = json!({"verb":"browser_read","pane":pane,"query":q});
            }
            "scroll" if !q["pages"].is_null() => q["verb"] = json!("browser_scroll_pages"),
            "eval_async" if q["body"] == "-" => {
                let mut body = String::new();
                std::io::stdin().read_to_string(&mut body)?;
                q["body"] = json!(body);
                q["verb"] = json!("browser_eval_async");
            }
            "wait" => {
                let condition = if let Some(raw) = q["typed"].as_str() {
                    serde_json::from_str(raw)?
                } else {
                    let (field, kind) = [
                        ("selector", "Selector"),
                        ("text", "Text"),
                        ("url", "Url"),
                        ("ready_state", "ReadyState"),
                        ("js", "Js"),
                    ]
                    .into_iter()
                    .find(|(k, _)| q[*k].is_string())
                    .context("Missing condition")?;
                    json!({(kind):q[field]})
                };
                ensure!(
                    q["timeout_ms"] != 0 && q["poll_ms"] != 0,
                    "Expected positive timeouts"
                );
                q = json!({"verb":"browser_wait","pane":pane,"condition":condition,"timeout_ms":q["timeout_ms"],"poll_ms":q["poll_ms"]});
            }
            _ => q["verb"] = json!(format!("browser_{name}")),
        }
        if receipt.enabled {
            let condition = if let Some(raw) = receipt.expectation {
                serde_json::from_str(&raw)?
            } else if let Some(text) = receipt.expect_text {
                json!({"Text":text})
            } else if let Some(url) = receipt.expect_url {
                json!({"Url":url})
            } else {
                Value::Null
            };
            q = json!({"verb":"browser_receipt","request":q,"condition":condition,"timeout_ms":receipt.outcome_timeout_ms});
        }
        if let Some(task) = task {
            q = json!({"verb":"browser_with_task","request":q,"task":task});
        }
        if let Some(id) = surface {
            return Ok(json!({"verb":"browser_on_surface","surface":key(id),"request":q}));
        }
        Ok(q)
    }
}
pub fn shorten(result: &mut Value) -> Result<()> {
    let value = &mut result["browser_result"]["value"];
    let mut doc: Value = serde_json::from_str(value.as_str().context("Expected a snapshot")?)?;
    if doc.get("action_id").is_some() {
        if doc["value"].is_string() {
            let mut snapshot = json!({"browser_result":{"value":doc["value"].take()}});
            shorten(&mut snapshot)?;
            doc["value"] = snapshot["browser_result"]["value"].take();
            *value = json!(doc.to_string());
        }
        return Ok(());
    }
    doc.as_object_mut()
        .context("Invalid snapshot")?
        .remove("markdown");
    for meta in doc["refs"]
        .as_object_mut()
        .context("Missing refs")?
        .values_mut()
    {
        meta.as_object_mut()
            .context("Invalid ref")?
            .remove("selector");
    }
    *value = json!(doc.to_string());
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn packet(args: &[&str]) -> Result<Value> {
        let cli = Cli::try_parse_from(
            ["flowmux", "browser"]
                .into_iter()
                .chain(args.iter().copied()),
        )?;
        let Action::Browser {
            action,
            surface,
            task,
            receipt,
        } = cli.command
        else {
            unreachable!()
        };
        action.packet(surface.as_deref(), task, receipt)
    }
    #[test]
    fn task_receipts_match_flowmuxctl() {
        let id = "84cc5f04-e57d-4a50-a36d-2a67b5a89db7";
        let p = packet(&[
            "--surface",
            "A",
            "--task",
            id,
            "click",
            "B",
            "ref",
            "--receipt",
            "--expect-text",
            "Saved",
        ])
        .unwrap();
        assert_eq!(p["request"]["task"], id);
        let receipt = &p["request"]["request"];
        assert_eq!(receipt["verb"], "browser_receipt");
        assert_eq!(receipt["condition"]["Text"], "Saved");
        assert_eq!(receipt["request"]["verb"], "browser_click");
        assert_eq!(
            packet(&["task", "B", "--step", "Ready"]).unwrap()["details"]["step"],
            "Ready"
        );
        assert!(packet(&["control", "B", "resume"]).is_err());
        assert!(packet(&["control", "B", "status", "--receipt"]).is_err());
        assert!(packet(&["--task", id, "open", "https://test.local"]).is_err());
    }
    #[test]
    fn pinned_browser_preserves_target_and_options() {
        let p = packet(&[
            "--surface",
            "surface:old",
            "find",
            "pane:B",
            "--role",
            "button",
            "--dense",
        ])
        .unwrap();
        assert_eq!(p["surface"], "old");
        assert_eq!(p["request"]["options"]["dense"], true);
        assert_eq!(p["request"]["pane"], "B");
        assert!(packet(&["--surface", "A", "open", "https://test.local"]).is_err());
    }
    #[test]
    fn page_dialog_commands_match_flowmuxctl() {
        assert_eq!(
            packet(&["dialog", "pane:B", "status"]).unwrap(),
            json!({"verb":"browser_dialog","pane":"B","action":{"op":"status"}})
        );
        assert_eq!(
            packet(&["dialog", "B", "accept", "uuid", "--text", "안녕"]).unwrap()["action"],
            json!({"op":"accept","id":"uuid","text":"안녕"})
        );
        assert_eq!(
            packet(&["dialog", "B", "accept", "uuid"]).unwrap()["action"]["text"],
            Value::Null
        );
        assert!(packet(&["dialog", "B", "dismiss", "uuid", "--text", "x"]).is_err());
        assert!(packet(&["dialog", "B", "dismiss"]).is_err());
    }
    #[test]
    fn download_commands_match_flowmuxctl() {
        let request = packet(&["download", "pane:B", "directory", "."]).unwrap();
        assert_eq!(request["verb"], "browser_download");
        assert_eq!(request["pane"], "B");
        assert_eq!(
            request["action"]["path"],
            json!(std::path::absolute(".").unwrap())
        );
        let request = packet(&["download", "B", "cancel", "12"]).unwrap();
        assert_eq!(request["action"], json!({"op":"cancel","id":12}));
        assert!(packet(&["download", "B", "cancel", "-1"]).is_err());
        assert_eq!(
            packet(&["download", "B", "list"]).unwrap()["action"],
            json!({"op":"list"})
        );
    }
    #[test]
    fn typed_browser_operations_match_native_packets() {
        let p = packet(&["navigate", "pane:B", "https://test.local", "--wait"]).unwrap();
        assert_eq!(p["action"]["Navigate"], "https://test.local");
        let p = packet(&["media", "B", "ref", "seek", "1.5"]).unwrap();
        assert_eq!(p["action"], json!({"op":"seek","seconds":1.5}));
        assert!(packet(&["wait", "B", "--selector", ".ok", "--url", "sample"]).is_err());
        assert_eq!(
            packet(&["wait", "B", "--js", "window.ready"]).unwrap()["condition"],
            json!({"Js":"window.ready"})
        );
        assert_eq!(
            packet(&["scroll", "B", "ref", "-5", "12"]).unwrap()["x"],
            -5
        );
    }
}
