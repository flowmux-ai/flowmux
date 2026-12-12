// SPDX-License-Identifier: GPL-3.0-or-later

use comrak::arena_tree::NodeEdge;
use comrak::nodes::{AstNode, ListType, NodeTable, NodeValue, TableAlignment};
use comrak::{format_commonmark, parse_document, Arena, Options};
use gtk::prelude::*;
use std::path::Path;

use super::{copy_button, highlight, label, tex, text_label};

#[derive(Default)]
pub(super) struct Blocks(Vec<RenderedBlock>);

struct RenderedBlock {
    widget: gtk::Box,
    tree: Vec<Option<NodeValue>>,
    /// The code blocks inside `widget`, in order, which its next drawing takes over.
    codes: Vec<Code>,
}

/// A code block and what its text can change through.
struct Code {
    root: gtk::Box,
    buffer: gtk::TextBuffer,
    language: String,
}

/// Code blocks passed from one drawing of a block to the next. A new text view learns its
/// lines' heights in idle time, so a block drawn again for each streamed word would lose its
/// height and get it back each time, and the transcript would jump with it.
#[derive(Default)]
struct Codes {
    spare: std::vec::IntoIter<Code>,
    drawn: Vec<Code>,
}

impl Codes {
    fn take(&mut self, language: &str, text: &str) -> gtk::Box {
        let code = match self.spare.next().filter(|old| old.language == language) {
            Some(old) => {
                old.root.unparent();
                highlight::update(&old.buffer, language, text);
                old
            }
            None => code_block(language, text),
        };
        let root = code.root.clone();
        self.drawn.push(code);
        root
    }
}

impl Blocks {
    pub fn render(&mut self, parent: &gtk::Box, markdown: &str, live: bool, base: &Path) {
        let arena = Arena::new();
        let document = parse_document(&arena, markdown, &options());
        let mut previous = None;
        let mut count = 0;
        for (index, node) in document.children().enumerate() {
            count = index + 1;
            let mut existing = self.0.get_mut(index);
            // Compare parsed blocks so a late reference definition can also update earlier text.
            let edges = || {
                node.traverse().map(|edge| match edge {
                    NodeEdge::Start(node) => Some(node),
                    NodeEdge::End(_) => None,
                })
            };
            if let Some(old) = existing.as_ref() {
                let mut nodes = edges();
                if old.tree.iter().all(|value| match (value, nodes.next()) {
                    (Some(value), Some(Some(node))) => *value == node.data().value,
                    (None, Some(None)) => true,
                    _ => false,
                }) && nodes.next().is_none()
                {
                    previous = Some(old.widget.clone());
                    continue;
                }
            }
            let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
            let mut codes = Codes {
                spare: existing
                    .as_mut()
                    .map(|old| std::mem::take(&mut old.codes))
                    .unwrap_or_default()
                    .into_iter(),
                drawn: Vec::new(),
            };
            block(&widget, node, 0, base, false, &mut codes);
            let tree = if live {
                edges()
                    .map(|node| node.map(|n| n.data().value.clone()))
                    .collect()
            } else {
                Vec::new()
            };
            let rendered = RenderedBlock {
                widget: widget.clone(),
                tree,
                codes: codes.drawn,
            };
            if let Some(old) = existing {
                parent.remove(&old.widget);
                *old = rendered;
            } else {
                self.0.push(rendered);
            }
            parent.insert_child_after(&widget, previous.as_ref());
            previous = Some(widget);
        }
        for old in self.0.drain(count..) {
            parent.remove(&old.widget);
        }
        if !live {
            self.settle();
        }
    }

    pub fn settle(&mut self) {
        for block in &mut self.0 {
            block.tree = Vec::new();
            block.codes = Vec::new();
        }
    }
}

fn options() -> Options<'static> {
    let mut options = Options::default();
    options.extension.strikethrough = true;
    options.extension.autolink = true;
    options.extension.table = true;
    options.extension.tasklist = true;
    options.extension.math_dollars = true;
    options.extension.math_code = true;
    options
}

pub(super) fn message(markdown: &str, base: &Path) -> gtk::Box {
    let contents = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let arena = Arena::new();
    for node in parse_document(&arena, markdown, &options()).children() {
        block(&contents, node, 0, base, true, &mut Codes::default());
    }
    if contents.first_child().is_none() {
        contents.append(&text_label(markdown));
    }
    contents
}

fn escape(text: &str) -> String {
    gtk::glib::markup_escape_text(text).to_string()
}

fn inline<'a>(node: &'a AstNode<'a>, depth: u16, keep_line_breaks: bool, base: &Path) -> String {
    if depth > 64 {
        return String::new();
    }
    let children = || {
        node.children()
            .map(|child| inline(child, depth + 1, keep_line_breaks, base))
            .collect::<String>()
    };
    match &node.data().value {
        NodeValue::Text(text) => escape(text),
        NodeValue::SoftBreak if !keep_line_breaks => " ".into(),
        NodeValue::SoftBreak | NodeValue::LineBreak => "\n".into(),
        NodeValue::Code(code) => {
            // ponytail: colors follow the style at render time; a later light/dark switch keeps
            // them until the answer is drawn again.
            let color = if adw::StyleManager::default().is_dark() {
                "#f0a479"
            } else {
                "#b4441b"
            };
            let span = format!(
                "<span font_family=\"monospace\" fgcolor=\"{color}\" bgcolor=\"#808080\" bgalpha=\"18%\">\u{2009}{}\u{2009}</span>",
                escape(&code.literal)
            );
            // A file path in code, such as `src/main.rs:12`, opens like a file link, unless the
            // code is already inside a link: Pango refuses a link within a link.
            let in_link = node
                .ancestors()
                .any(|ancestor| matches!(ancestor.data().value, NodeValue::Link(_)));
            match code_path(&code.literal, base).filter(|_| !in_link) {
                Some(target) => format!(
                    "<a href=\"{}{}\">{span}</a>",
                    super::FILE_LINK,
                    escape(&target)
                ),
                None => span,
            }
        }
        // A formula on its own line stays on its own line.
        NodeValue::Math(math) if math.display_math => {
            format!("\n<i>{}</i>\n", escape(&tex::text(&math.literal)))
        }
        NodeValue::Math(math) => format!("<i>{}</i>", escape(&tex::text(&math.literal))),
        NodeValue::Strong => format!("<b>{}</b>", children()),
        NodeValue::Emph => format!("<i>{}</i>", children()),
        NodeValue::Strikethrough => format!("<s>{}</s>", children()),
        NodeValue::HtmlInline(html)
            if ["<br>", "<br/>", "<br />"]
                .iter()
                .any(|tag| html.eq_ignore_ascii_case(tag)) =>
        {
            "\n".into()
        }
        NodeValue::HtmlInline(html) => escape(html),
        NodeValue::Image(_) => String::new(),
        NodeValue::Link(link) => match link_target(&link.url) {
            Some(target) => format!("<a href=\"{}\">{}</a>", escape(&target), children()),
            None => children(),
        },
        _ => children(),
    }
}

/// The code's text when it names a file that exists, relative to the chat's folder or
/// absolute, with or without a line.
fn code_path(code: &str, base: &Path) -> Option<String> {
    let code = code.trim();
    if code.len() >= 512
        || code.starts_with('-')
        || code.contains(char::is_whitespace)
        || !code.contains(['/', '.'])
    {
        return None;
    }
    let path = if base.join(code).is_file() {
        code
    } else {
        let (path, _) = super::file_line(code);
        if path == code || !base.join(path).is_file() {
            return None;
        }
        path
    };
    Some(format!(
        "{}{}",
        super::escape_file_path(path),
        &code[path.len()..]
    ))
}

/// Web links open in the browser; paths open in Flowmux through the transcript's `chat.open-file`.
fn link_target(url: &str) -> Option<String> {
    if url.starts_with("https://") || url.starts_with("http://") {
        return Some(url.into());
    }
    let path = url.strip_prefix("file://").unwrap_or(url);
    // `mailto:` and other schemes stay text; `src/main.rs:12` is a path with a line.
    let scheme = path.split_once(':').is_some_and(|(scheme, rest)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
            && !rest.starts_with(|c: char| c.is_ascii_digit())
    });
    if path.is_empty() || path.starts_with('#') || scheme {
        return None;
    }
    Some(format!("{}{path}", super::FILE_LINK))
}

/// The text of an image's alt description.
fn plain<'a>(node: &'a AstNode<'a>) -> String {
    node.descendants()
        .filter_map(|child| match &child.data().value {
            NodeValue::Text(text) => Some(text.to_string()),
            NodeValue::Code(code) => Some(code.literal.clone()),
            _ => None,
        })
        .collect()
}

fn block<'a>(
    box_: &gtk::Box,
    node: &'a AstNode<'a>,
    depth: u16,
    base: &Path,
    keep_line_breaks: bool,
    codes: &mut Codes,
) {
    if depth > 32 {
        return;
    }
    match &node.data().value {
        NodeValue::CodeBlock(code_block) => {
            let language = code_block.info.split_whitespace().next().unwrap_or("");
            if language.eq_ignore_ascii_case("math") {
                let formula = text_label("");
                formula.set_markup(&format!(
                    "<i>{}</i>",
                    escape(&tex::text(&code_block.literal))
                ));
                formula.set_xalign(0.5);
                box_.append(&formula);
            } else {
                box_.append(&codes.take(language, &code_block.literal));
            }
        }
        NodeValue::HtmlBlock(html) => box_.append(&text_label(&html.literal)),
        NodeValue::Table(table) => render_table(box_, node, table, base),
        NodeValue::ThematicBreak => box_.append(&gtk::Separator::new(gtk::Orientation::Horizontal)),
        NodeValue::BlockQuote => {
            let quoted = gtk::Box::new(gtk::Orientation::Vertical, 4);
            quoted.add_css_class("dim-label");
            quoted.add_css_class("flowmux-chat-quote");
            for child in node.children() {
                block(&quoted, child, depth + 1, base, keep_line_breaks, codes);
            }
            box_.append(&quoted);
        }
        NodeValue::List(list) => {
            for (index, item) in node.children().enumerate() {
                // A grid measures the text once per width; a horizontal box searches widths
                // for wrapped text and reshapes every label many times.
                let row = gtk::Grid::builder().column_spacing(5).build();
                let marker =
                    match &item.data().value {
                        NodeValue::TaskItem(task) => {
                            let checked = task.symbol.is_some();
                            let marker = label(if checked { "☑" } else { "☐" });
                            marker.update_property(&[gtk::accessible::Property::Label(
                                if checked { "Checked" } else { "Unchecked" },
                            )]);
                            marker
                        }
                        _ if list.list_type == ListType::Ordered => {
                            label(&format!("{}.", list.start + index))
                        }
                        _ => label("•"),
                    };
                // A tight row would otherwise give the marker one character's width: "1" over ".".
                marker.set_wrap(false);
                marker.set_valign(gtk::Align::Start);
                row.attach(&marker, 0, 0, 1, 1);
                let text = gtk::Box::new(gtk::Orientation::Vertical, 4);
                text.set_hexpand(true);
                for child in item.children() {
                    block(&text, child, depth + 1, base, keep_line_breaks, codes);
                }
                row.attach(&text, 1, 0, 1, 1);
                box_.append(&row);
            }
        }
        _ => {
            let text = text_label("");
            let markup = inline(node, 0, keep_line_breaks, base);
            match &node.data().value {
                NodeValue::Heading(heading) => {
                    text.set_markup(&format!("<b>{markup}</b>"));
                    text.add_css_class(match heading.level {
                        1 => "flowmux-chat-h1",
                        2 => "flowmux-chat-h2",
                        _ => "flowmux-chat-h3",
                    });
                }
                _ => text.set_markup(&markup),
            }
            // At zero minimum width Pango lays out a long paragraph one glyph per
            // line on every append. Give top-level answers a small measuring width
            // within the chat controls' footprint. Keep a single selectable label.
            if depth == 0
                && !keep_line_breaks
                && matches!(node.data().value, NodeValue::Paragraph)
                && text.text().len() >= 4096
            {
                text.set_width_chars(10);
            }
            // Images and videos follow the text they appear in.
            let media: Vec<_> = node
                .descendants()
                .filter_map(|child| match &child.data().value {
                    NodeValue::Image(link) => Some((link.url.clone(), plain(child))),
                    _ => None,
                })
                .collect();
            if media.is_empty() || !text.text().trim().is_empty() {
                box_.append(&text);
            }
            for (src, alt) in media {
                box_.append(&super::media::media(&src, &alt, base));
            }
        }
    }
}

fn render_table<'a>(box_: &gtk::Box, node: &'a AstNode<'a>, table: &NodeTable, base: &Path) {
    // shortcut: show large tables as source to bound GTK widgets, revisit with virtualized rows.
    if table.num_rows.saturating_mul(table.num_columns) > 512 {
        let mut source = String::new();
        format_commonmark(node, &Options::default(), &mut source).unwrap();
        box_.append(&code("Markdown", &source));
        return;
    }
    let grid = gtk::Grid::new();
    grid.set_halign(gtk::Align::Start);
    grid.set_valign(gtk::Align::Start);
    grid.add_css_class("flowmux-chat-table");
    grid.update_property(&[gtk::accessible::Property::Label("Markdown table")]);
    for (y, row) in node.children().enumerate() {
        for (x, cell) in row.children().enumerate() {
            let text = text_label("");
            text.set_markup(&inline(cell, 0, false, base));
            text.set_wrap(false);
            let (_, width, ..) = text.measure(gtk::Orientation::Horizontal, -1);
            let average = text
                .pango_context()
                .metrics(None, None)
                .approximate_char_width();
            if width > 28 * average / gtk::pango::SCALE {
                grid.set_halign(gtk::Align::Fill);
                text.set_hexpand(true);
                text.set_wrap(true);
                text.set_width_chars(18);
            }
            text.set_xalign(match table.alignments[x] {
                TableAlignment::Center => 0.5,
                TableAlignment::Right => 1.0,
                _ => 0.0,
            });
            text.set_yalign(0.0);
            text.set_max_width_chars(28);
            text.add_css_class("flowmux-chat-table-cell");
            if y == 0 {
                text.add_css_class("heading");
            }
            grid.attach(&text, x as i32, y as i32, 1, 1);
        }
    }
    let frame = gtk::ScrolledWindow::builder()
        .child(&grid)
        .propagate_natural_height(true)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let wraps = grid.halign() == gtk::Align::Fill;
    if wraps {
        // Horizontal scrolling makes GTK request the height at the grid's minimum width.
        // Measure at the viewport width so a wide table gives unused lines back to the chat.
        frame.set_propagate_natural_height(false);
        frame.set_vscrollbar_policy(gtk::PolicyType::External);
    }
    let weak = frame.downgrade();
    frame.hadjustment().connect_changed(move |adjustment| {
        let Some(frame) = weak.upgrade() else { return };
        let (minimum, ..) = grid.measure(gtk::Orientation::Horizontal, -1);
        let available = adjustment.page_size() as i32;
        // Reserve the space a non-overlay scrollbar needs below the last row.
        frame.set_hscrollbar_policy(if minimum > available {
            gtk::PolicyType::Always
        } else {
            gtk::PolicyType::Automatic
        });
        if wraps {
            let (_, height, ..) = grid.measure(gtk::Orientation::Vertical, minimum.max(available));
            frame.set_min_content_height(height);
        }
    });
    box_.append(&frame);
}

pub(super) fn code(language: &str, code: &str) -> gtk::Box {
    code_block(language, code).root
}

fn buffer_text(buffer: &gtk::TextBuffer) -> gtk::glib::GString {
    buffer.text(&buffer.start_iter(), &buffer.end_iter(), true)
}

fn code_block(language: &str, code: &str) -> Code {
    let buffer = highlight::buffer(language, code);
    let root = gtk::Box::new(gtk::Orientation::Vertical, 3);
    root.add_css_class("card");
    root.set_overflow(gtk::Overflow::Hidden);
    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    toolbar.add_css_class("flowmux-chat-code-toolbar");
    let name = label(language);
    // A wrapping name in this row would make it search widths on every measure.
    name.set_wrap(false);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.set_hexpand(true);
    name.add_css_class("dim-label");
    toolbar.append(&name);
    // The buttons act on the text shown when they are pressed; it grows while it streams.
    let copy = copy_button("Copy code");
    let shown = buffer.clone();
    copy.connect_clicked(move |button| button.clipboard().set_text(&buffer_text(&shown)));
    if language.eq_ignore_ascii_case("mermaid") {
        toolbar.append(&diagram_button(&buffer));
    }
    if let Some(extension) = preview_extension(language) {
        toolbar.append(&preview_button(extension, &buffer));
    }
    // Long lines scroll sideways by default; Wrap fits them to the chat's width.
    let wrap = gtk::ToggleButton::with_label("Wrap");
    wrap.add_css_class("flat");
    wrap.set_tooltip_text(Some("Wrap long lines"));
    toolbar.append(&wrap);
    toolbar.append(&copy);
    root.append(&toolbar);
    let view = gtk::TextView::builder()
        .buffer(&buffer)
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::None)
        .left_margin(6)
        .right_margin(6)
        .top_margin(4)
        .bottom_margin(4)
        .build();
    crate::ui::popover_pos::keep_text_menu_clicks(&view);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&view)
        .propagate_natural_height(true)
        .max_content_height(340)
        .build();
    let text = view.clone();
    let sideways = scroller.clone();
    wrap.connect_toggled(move |wrap| {
        let wrapped = wrap.is_active();
        text.set_wrap_mode(if wrapped {
            gtk::WrapMode::WordChar
        } else {
            gtk::WrapMode::None
        });
        sideways.set_hscrollbar_policy(if wrapped {
            gtk::PolicyType::Never
        } else {
            gtk::PolicyType::Automatic
        });
    });
    root.append(&scroller);
    Code {
        root,
        buffer,
        language: language.into(),
    }
}

/// The file type a code block's page or drawing previews as; `None` for other code.
fn preview_extension(language: &str) -> Option<&'static str> {
    match language.to_ascii_lowercase().as_str() {
        "html" | "htm" | "xhtml" => Some("html"),
        "svg" => Some("svg"),
        _ => None,
    }
}

/// Shows an answer's HTML page or SVG drawing in Flowmux's browser, beside the chat. Outside
/// a conversation, such as in an agent's full view, the system browser shows it.
fn preview_button(extension: &'static str, code: &gtk::TextBuffer) -> gtk::Button {
    let button = gtk::Button::from_icon_name("web-browser-symbolic");
    button.add_css_class("flat");
    button.set_tooltip_text(Some("Preview in the browser"));
    button.update_property(&[gtk::accessible::Property::Label("Preview in the browser")]);
    let page = code.clone();
    button.connect_clicked(move |button| {
        let uri = match preview_file(extension, &buffer_text(&page)) {
            Ok(path) => gtk::gio::File::for_path(path).uri(),
            Err(error) => {
                tracing::warn!(%error, "unable to write the preview");
                return;
            }
        };
        if button
            .activate_action("chat.open-link", Some(&uri.to_variant()))
            .is_err()
        {
            let _ = gtk::gio::AppInfo::launch_default_for_uri(
                &uri,
                None::<&gtk::gio::AppLaunchContext>,
            );
        }
    });
    button
}

/// Writes a preview where only this user can read it: in Flowmux's own state directory rather
/// than the shared temporary one, which another user could have prepared.
// ponytail: previews are never pruned; remove them with their chat if the directory grows.
fn preview_file(extension: &str, page: &str) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let directory = flowmux_config::paths::state_dir()
        .ok_or_else(|| std::io::Error::other("No state directory"))?
        .join("chat-previews");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)?;
    let path = directory.join(format!("{}.{extension}", uuid::Uuid::new_v4()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?
        .write_all(page.as_bytes())?;
    Ok(path)
}

/// Draws a Mermaid diagram in the Markdown viewer, which renders Mermaid.
// ponytail: the chat does not draw diagrams itself; that needs a web view per diagram.
fn diagram_button(code: &gtk::TextBuffer) -> gtk::Button {
    let button = gtk::Button::from_icon_name("image-x-generic-symbolic");
    button.add_css_class("flat");
    button.set_tooltip_text(Some("Open diagram"));
    button.update_property(&[gtk::accessible::Property::Label("Open diagram")]);
    let code = code.clone();
    button.connect_clicked(move |_| {
        let document = format!("```mermaid\n{}\n```\n", buffer_text(&code).trim_end());
        let opened = preview_file("md", &document)
            .and_then(|path| crate::ui::file_browser::launch_markdown_viewer(&path));
        if let Err(error) = opened {
            tracing::warn!(%error, "unable to open the diagram");
        }
    });
    button
}

#[cfg(all(test, not(target_os = "macos")))]
mod preview_tests {
    use super::*;

    #[gtk::test]
    fn html_and_svg_blocks_offer_a_preview() {
        let has_preview = |language: &str| {
            let root = code(language, "<p>Hi</p>");
            let mut stack = vec![root.upcast::<gtk::Widget>()];
            let mut found = false;
            while let Some(widget) = stack.pop() {
                found |= widget.tooltip_text().as_deref() == Some("Preview in the browser");
                let mut child = widget.first_child();
                while let Some(next) = child {
                    child = next.next_sibling();
                    stack.push(next);
                }
            }
            found
        };
        assert!(has_preview("html") && has_preview("HTML") && has_preview("svg"));
        assert!(!has_preview("rust") && !has_preview(""));
        let path = preview_file("html", "<p>Hi</p>").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "<p>Hi</p>");
        assert!(path
            .extension()
            .is_some_and(|extension| extension == "html"));
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[gtk::test]
    fn wide_glyph_cells_wrap_like_long_ones() {
        let parent = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let hangul = "한국어로 적은 설명은 글자 폭이 넓어서 줄을 바꿔야";
        let markdown = format!("| 항목 | 설명 |\n| --- | --- |\n| 빌드 | {hangul} |");
        Blocks::default().render(&parent, &markdown, false, Path::new("/"));
        let mut cells = Vec::new();
        let mut child = parent.first_child();
        while let Some(widget) = child {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                cells.push((label.text().to_string(), label.wraps()));
            }
            child = widget
                .first_child()
                .or_else(|| widget.next_sibling())
                .or_else(|| {
                    let mut parent = widget.parent();
                    while let Some(ancestor) = parent {
                        if let Some(next) = ancestor.next_sibling() {
                            return Some(next);
                        }
                        parent = ancestor.parent();
                    }
                    None
                });
        }
        assert!(cells.contains(&("항목".into(), false)), "{cells:?}");
        assert!(cells.contains(&(hangul.into(), true)), "{cells:?}");
    }

    #[gtk::test]
    fn code_inside_a_link_does_not_link_again() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("Cargo.toml"), "").unwrap();
        let arena = Arena::new();
        let document = parse_document(&arena, "See [`Cargo.toml`](Cargo.toml).", &options());
        let paragraph = document.first_child().unwrap();
        let markup = inline(paragraph, 0, false, directory.path());
        assert_eq!(markup.matches("<a ").count(), 1, "{markup}");
        // GTK reads `<a>` itself, so the label shows the text only if the markup is valid.
        let label = gtk::Label::new(None);
        label.set_markup(&markup);
        assert!(label.text().contains("Cargo.toml"), "{markup}");
    }

    #[test]
    fn tool_image_paths_survive_markdown() {
        // The Agent Host writes tool images in this form.
        let arena = Arena::new();
        let document = parse_document(
            &arena,
            r"![A \[b\]](</tmp/shot (1) \<x\>.png>)",
            &Options::default(),
        );
        let image = document
            .descendants()
            .find_map(|node| match &node.data().value {
                NodeValue::Image(link) => Some(link.url.clone()),
                _ => None,
            });
        assert_eq!(image.as_deref(), Some("/tmp/shot (1) <x>.png"));
    }

    #[test]
    fn links_open_web_pages_and_project_files() {
        assert_eq!(
            link_target("https://x.dev").as_deref(),
            Some("https://x.dev")
        );
        assert_eq!(
            link_target("src/main.rs:12").as_deref(),
            Some("flowmux-file:src/main.rs:12")
        );
        assert_eq!(
            link_target("file:///a/b.rs#L3").as_deref(),
            Some("flowmux-file:/a/b.rs#L3")
        );
        assert_eq!(
            link_target("a%20b.rs#L1").as_deref(),
            Some("flowmux-file:a%20b.rs#L1")
        );
        assert_eq!(
            link_target("file:///repo/a%20b.rs").as_deref(),
            Some("flowmux-file:/repo/a%20b.rs")
        );
        assert_eq!(link_target("mailto:me@example.com"), None);
        assert_eq!(link_target("#section"), None);
    }

    #[gtk::test]
    fn inline_code_and_headings_keep_their_text() {
        adw::init().unwrap();
        let parent = gtk::Box::new(gtk::Orientation::Vertical, 6);
        Blocks::default().render(
            &parent,
            "# Title\n\nRun `cargo test` [here](src/lib.rs:4).",
            false,
            Path::new("/"),
        );
        let heading = parent
            .first_child()
            .unwrap()
            .first_child()
            .and_downcast::<gtk::Label>()
            .unwrap();
        assert!(heading.has_css_class("flowmux-chat-h1"));
        let body = parent
            .last_child()
            .unwrap()
            .first_child()
            .and_downcast::<gtk::Label>()
            .unwrap();
        // A markup error would leave the label empty.
        assert_eq!(body.text(), "Run \u{2009}cargo test\u{2009} here.");
        assert!(body.label().contains("href=\"flowmux-file:src/lib.rs:4\""));
    }

    #[gtk::test]
    fn message_renders_inline_markdown_and_keeps_line_breaks() {
        let message = message("**First line**\nSecond line", Path::new("/"));
        let text = message.first_child().and_downcast::<gtk::Label>().unwrap();
        assert_eq!(text.label(), "<b>First line</b>\nSecond line");
    }

    #[gtk::test]
    fn long_streamed_paragraph_wraps_and_keeps_one_selectable_linked_label() {
        let parent = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let mut blocks = Blocks::default();
        let prefix = "한글 and English ".repeat(350);
        for live in [true, false] {
            let end = if live { "partial" } else { "complete" };
            let source = format!("{prefix}[{end}](src/lib.rs)");
            blocks.render(&parent, &source, live, Path::new("/"));
            let row = parent.first_child().unwrap();
            assert!(row.next_sibling().is_none());
            let label = row.first_child().and_downcast::<gtk::Label>().unwrap();
            assert!(label.next_sibling().is_none());
            assert!(label.is_selectable() && label.wraps());
            assert_eq!(label.text().as_str(), format!("{prefix}{end}"));
            assert!(label.label().contains("flowmux-file:src/lib.rs"));
            assert!(label.width_chars() > 0);
            assert!(label.measure(gtk::Orientation::Horizontal, -1).0 < 180);
        }
    }

    #[gtk::test]
    fn streaming_keeps_unchanged_blocks_and_resolves_late_links() {
        let parent = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let mut blocks = Blocks::default();
        let start = "## Progress\n\nSee [the docs][help].\n\n```rust\nlet value = 1;\n```\n";
        blocks.render(&parent, start, true, Path::new("/"));
        let heading = parent.first_child().unwrap();
        let paragraph = heading.next_sibling().unwrap();
        let code = parent.last_child().unwrap();
        let complete = format!("{start}\n[help]: https://example.com\n\nDone.");
        blocks.render(&parent, &complete, false, Path::new("/"));

        assert_eq!(parent.first_child(), Some(heading.clone()));
        let linked = heading.next_sibling().unwrap();
        assert_ne!(linked, paragraph);
        let label = linked.first_child().and_downcast::<gtk::Label>().unwrap();
        assert!(label.label().contains("href=\"https://example.com\""));
        assert_eq!(linked.next_sibling(), Some(code));
        assert!(blocks.0.iter().all(|block| block.tree.is_empty()));
    }

    #[gtk::test]
    fn gfm_layout_keeps_table_cells_and_task_states() {
        let parent = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let markdown =
            "| Check | Count |\n| --- | ---: |\n| **Pass**<br>통과 | 3 |\n\n- [x] Verify\n- [ ] Ship";
        Blocks::default().render(&parent, markdown, false, Path::new("/"));
        let scroller = parent
            .first_child()
            .unwrap()
            .first_child()
            .and_downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let (_, height, ..) = scroller.measure(gtk::Orientation::Vertical, 500);
        assert!(height < 100, "two-row table measured {height}px");
        let grid = scroller
            .child()
            .and_downcast::<gtk::Viewport>()
            .unwrap()
            .child()
            .and_downcast::<gtk::Grid>()
            .unwrap();
        let pass = grid.child_at(0, 1).and_downcast::<gtk::Label>().unwrap();
        let count = grid.child_at(1, 1).and_downcast::<gtk::Label>().unwrap();
        assert_eq!(pass.label(), "<b>Pass</b>\n통과");
        assert_eq!(count.text(), "3");
        assert_eq!(count.xalign(), 1.0);
        assert_eq!(count.yalign(), 0.0);
        let list = parent.last_child().unwrap();
        for (row, mark) in [(list.first_child(), "☑"), (list.last_child(), "☐")] {
            let label = row
                .unwrap()
                .first_child()
                .and_downcast::<gtk::Label>()
                .unwrap();
            assert_eq!(label.text(), mark);
        }
    }

    #[gtk::test]
    fn long_cells_do_not_reserve_extra_height() {
        let parent = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let long = "a sentence long enough to wrap inside its table cell ".repeat(3);
        let markdown =
            format!("| Item | Note |\n| --- | --- |\n| One | {long} |\n| Two | {long} |");
        Blocks::default().render(&parent, &markdown, false, Path::new("/"));
        let scroller = parent
            .first_child()
            .unwrap()
            .first_child()
            .and_downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let grid = scroller
            .child()
            .and_downcast::<gtk::Viewport>()
            .unwrap()
            .child()
            .unwrap();
        let mut heights = Vec::new();
        for width in [360, 900, 360] {
            scroller.allocate(width, 200, -1, None);
            let (_, drawn, ..) = grid.measure(gtk::Orientation::Vertical, grid.width());
            let (_, reserved, ..) = scroller.measure(gtk::Orientation::Vertical, width);
            assert!((reserved - drawn).abs() <= 2, "{reserved}px for {drawn}px");
            heights.push(reserved);
        }
        assert!(heights[0] > heights[1] && heights[0] == heights[2]);
        scroller.set_overlay_scrolling(false);
        scroller.allocate(72, 200, -1, None);
        let (_, height, ..) = scroller.measure(gtk::Orientation::Vertical, 72);
        scroller.allocate(72, height, -1, None);
        assert!(scroller.hadjustment().upper() > scroller.hadjustment().page_size());
        assert!(scroller.vadjustment().upper() <= scroller.vadjustment().page_size() + 1.0);
    }

    #[gtk::test]
    fn large_table_preserves_content_as_markdown() {
        let parent = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let markdown = format!(
            "| Key | Value |\n| --- | --- |\n{}| Last | End |",
            "| Row | OK |\n".repeat(256)
        );
        Blocks::default().render(&parent, &markdown, false, Path::new("/"));
        let code = parent
            .first_child()
            .unwrap()
            .first_child()
            .and_downcast::<gtk::Box>()
            .unwrap();
        let scroller = code
            .last_child()
            .and_downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let buffer = scroller
            .child()
            .and_downcast::<gtk::TextView>()
            .unwrap()
            .buffer();
        assert!(buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .contains("| Last | End |"));
    }
}

#[cfg(test)]
mod code_path_tests {
    use super::code_path;

    #[test]
    fn code_that_names_a_file_links_to_it() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("src")).unwrap();
        std::fs::write(folder.path().join("src/main.rs"), "").unwrap();
        let base = folder.path();
        assert_eq!(
            code_path("src/main.rs", base).as_deref(),
            Some("src/main.rs")
        );
        assert_eq!(
            code_path("src/main.rs:12", base).as_deref(),
            Some("src/main.rs:12")
        );
        std::fs::write(base.join("a#L3.txt"), "").unwrap();
        assert_eq!(code_path("a#L3.txt", base).as_deref(), Some("a%23L3.txt"));
        // Commands, missing files and folders stay code.
        assert_eq!(code_path("cargo build", base), None);
        assert_eq!(code_path("src/lib.rs", base), None);
        assert_eq!(code_path("src", base), None);
        assert_eq!(code_path("--release", base), None);
    }
}
