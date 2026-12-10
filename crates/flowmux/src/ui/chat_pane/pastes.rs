// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::{Cell, RefCell};

use anyhow::{anyhow, ensure, Context, Result};
use gtk::{gdk, gio, prelude::*};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Content {
    Text(String),
    Image(String),
}

pub(super) struct Pastes {
    pub root: gtk::ScrolledWindow,
    row: gtk::Box,
    items: RefCell<Vec<Paste>>,
    pub revision: Cell<u64>,
}

struct Paste {
    at: gtk::TextMark,
    body: Body,
    chip: gtk::Box,
}

enum Body {
    Text(Fold),
    Image(String),
}

struct Fold {
    end: gtk::TextMark,
    preview: gtk::TextTag,
    hidden: gtk::TextTag,
}

impl Fold {
    fn insert(
        buffer: &gtk::TextBuffer,
        cursor: &gtk::TextIter,
        text: &str,
    ) -> (gtk::TextMark, Self) {
        // Each fold owns its tags so text typed between adjacent folds stays visible.
        let preview = gtk::TextTag::builder()
            .weight(600)
            .background_rgba(&gdk::RGBA::new(0.5, 0.5, 0.5, 0.25))
            .build();
        let hidden = gtk::TextTag::builder().invisible(true).build();
        let tags = buffer.tag_table();
        tags.add(&preview);
        tags.add(&hidden);
        let offset = cursor.offset();
        let mut finish = *cursor;
        // The real text participates in GTK's undo history. Folding only changes its display.
        buffer.insert(&mut finish, text);
        let start = buffer.iter_at_offset(offset);
        let trimmed = text.trim_start();
        let leading = text[..text.len() - trimmed.len()].chars().count() as i32;
        let first = buffer.iter_at_offset(offset + leading);
        let mut last = first;
        for _ in 0..32 {
            if last >= finish || last.ends_line() || !last.forward_cursor_position() {
                break;
            }
        }
        let last = last.min(finish);
        buffer.apply_tag(&hidden, &start, &first);
        buffer.apply_tag(&preview, &first, &last);
        buffer.apply_tag(&hidden, &last, &finish);
        let end = buffer.create_mark(None, &finish, true);
        (
            buffer.create_mark(None, &start, false),
            Self {
                end,
                preview,
                hidden,
            },
        )
    }
}

impl Pastes {
    pub fn new() -> Self {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        row.set_margin_start(8);
        row.set_margin_end(8);
        row.set_margin_top(6);
        let root = gtk::ScrolledWindow::builder()
            .child(&row)
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .visible(false)
            .build();
        Self {
            root,
            row,
            items: RefCell::default(),
            revision: Cell::new(0),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.borrow().is_empty()
    }

    pub fn push(
        &self,
        view: &gtk::TextView,
        cursor: &gtk::TextIter,
        content: Content,
        remove: impl Fn(&gtk::TextMark) + 'static,
    ) {
        let buffer = view.buffer();
        let offset = cursor.offset();
        let name = match &content {
            Content::Text(text) => format!("Pasted text · {} lines", text.lines().count()),
            Content::Image(_) => "Pasted image".into(),
        };
        let chip = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        chip.add_css_class("flowmux-chat-paste");
        let (at, body) = match content {
            Content::Text(text) => {
                let (at, fold) = Fold::insert(&buffer, cursor, &text);
                let location = gtk::Button::with_label(&name);
                location.add_css_class("flat");
                location.set_tooltip_text(Some("Select pasted text"));
                location.connect_clicked({
                    let view = view.downgrade();
                    let (at, end) = (at.clone(), fold.end.clone());
                    move |_| {
                        if let Some(view) = view.upgrade() {
                            let buffer = view.buffer();
                            view.grab_focus();
                            buffer.select_range(
                                &buffer.iter_at_mark(&at),
                                &buffer.iter_at_mark(&end),
                            );
                            view.scroll_mark_onscreen(&at);
                        }
                    }
                });
                chip.append(&location);
                (at, Body::Text(fold))
            }
            Content::Image(id) => {
                self.unfold_edited(&buffer, cursor, cursor);
                chip.append(&super::transcript::attachment_thumbnail(&id));
                chip.append(&gtk::Label::new(Some(&name)));
                (buffer.create_mark(None, cursor, true), Body::Image(id))
            }
        };
        let button = gtk::Button::from_icon_name("window-close-symbolic");
        button.add_css_class("flat");
        button.update_property(&[gtk::accessible::Property::Label(&format!("Remove {name}"))]);
        button.set_tooltip_text(Some(match &body {
            Body::Text(_) => "Remove pasted text",
            Body::Image(_) => "Remove pasted image",
        }));
        let mark = at.clone();
        button.connect_clicked(move |_| remove(&mark));
        chip.append(&button);
        let mut items = self.items.borrow_mut();
        let index = items.partition_point(|item| {
            let position = buffer.iter_at_mark(&item.at).offset();
            position < offset || (position == offset && matches!(item.body, Body::Image(_)))
        });
        let previous = index.checked_sub(1).map(|index| &items[index].chip);
        self.row.insert_child_after(&chip, previous);
        items.insert(index, Paste { at, body, chip });
        self.root.set_visible(true);
    }

    pub fn remove(&self, buffer: &gtk::TextBuffer, mark: &gtk::TextMark) -> bool {
        let mut items = self.items.borrow_mut();
        let Some(index) = items.iter().position(|item| item.at == *mark) else {
            return false;
        };
        let item = items.remove(index);
        self.root.set_visible(!items.is_empty());
        drop(items);
        let mut start = buffer.iter_at_mark(&item.at);
        let end = match &item.body {
            Body::Text(fold) => Some(buffer.iter_at_mark(&fold.end)),
            Body::Image(_) => None,
        };
        self.forget(buffer, item);
        if let Some(mut end) = end {
            buffer.begin_user_action();
            buffer.delete(&mut start, &mut end);
            buffer.end_user_action();
        }
        true
    }

    fn forget(&self, buffer: &gtk::TextBuffer, item: Paste) {
        if let Body::Text(fold) = item.body {
            let tags = buffer.tag_table();
            tags.remove(&fold.preview);
            tags.remove(&fold.hidden);
            buffer.delete_mark(&fold.end);
        }
        buffer.delete_mark(&item.at);
        self.row.remove(&item.chip);
    }

    // Editing inside a preview unfolds the remaining text. An edit outside it moves its marks.
    pub fn unfold_edited(
        &self,
        buffer: &gtk::TextBuffer,
        from: &gtk::TextIter,
        to: &gtk::TextIter,
    ) {
        let mut items = self.items.borrow_mut();
        for item in items.extract_if(.., |item| {
            matches!(&item.body, Body::Text(fold)
                if *from < buffer.iter_at_mark(&fold.end) && *to > buffer.iter_at_mark(&item.at))
        }) {
            self.forget(buffer, item);
        }
        self.root.set_visible(!items.is_empty());
    }

    pub fn at_cursor(&self, buffer: &gtk::TextBuffer, forward: bool) -> Option<gtk::TextMark> {
        let cursor = buffer.cursor_position();
        self.items
            .borrow()
            .iter()
            .rev()
            .find(|item| {
                let start = buffer.iter_at_mark(&item.at).offset();
                match &item.body {
                    Body::Text(fold) => {
                        let end = buffer.iter_at_mark(&fold.end).offset();
                        if forward {
                            start <= cursor && cursor < end
                        } else {
                            start < cursor && cursor <= end
                        }
                    }
                    Body::Image(_) => !forward && start == cursor,
                }
            })
            .map(|item| item.at.clone())
    }

    /// The caret, first moved out of a paste's hidden text. GTK rests it there, at a preview's
    /// end or on a hidden line, where it shows at the paste's edge; an edit there would unfold
    /// the paste and put the new text inside it. Within the preview it stays, as typing there
    /// unfolds the paste on purpose.
    pub fn caret(&self, buffer: &gtk::TextBuffer) -> gtk::TextIter {
        let caret = buffer.iter_at_mark(&buffer.get_insert());
        if buffer.has_selection() {
            return caret;
        }
        let target = self.items.borrow().iter().find_map(|item| {
            let Body::Text(fold) = &item.body else {
                return None;
            };
            let (at, end) = (
                buffer.iter_at_mark(&item.at),
                buffer.iter_at_mark(&fold.end),
            );
            let mut before = caret;
            if caret <= at
                || caret >= end
                || (before.backward_char()
                    && before.has_tag(&fold.preview)
                    && caret.has_tag(&fold.preview))
            {
                return None;
            }
            // Past the preview's first character, the caret belongs after the paste.
            let mut probe = caret;
            Some(if probe.backward_to_tag_toggle(Some(&fold.preview)) {
                end
            } else {
                at
            })
        });
        let Some(target) = target else { return caret };
        buffer.place_cursor(&target);
        target
    }

    pub fn selection(&self, buffer: &gtk::TextBuffer) -> Option<(gtk::TextIter, gtk::TextIter)> {
        let (mut start, mut end) = buffer.selection_bounds()?;
        let mut includes_paste = false;
        for item in self.items.borrow().iter() {
            if let Body::Text(fold) = &item.body {
                let (a, b) = (
                    buffer.iter_at_mark(&item.at),
                    buffer.iter_at_mark(&fold.end),
                );
                if start < b && end > a {
                    start = start.min(a);
                    end = end.max(b);
                    includes_paste = true;
                }
            }
        }
        includes_paste.then_some((start, end))
    }

    pub fn expand_selection(&self, buffer: &gtk::TextBuffer) {
        if let Some((start, end)) = self.selection(buffer) {
            buffer.select_range(&end, &start);
        }
    }

    pub fn clear(&self, buffer: &gtk::TextBuffer) {
        self.revision.set(self.revision.get().wrapping_add(1));
        for item in self.items.take() {
            self.forget(buffer, item);
        }
        self.root.set_visible(false);
    }

    pub fn composed(&self, buffer: &gtk::TextBuffer) -> super::Composed {
        let mut draft = super::Composed::default();
        let mut previous = buffer.start_iter();
        let mut paste_chars = 0;
        for item in self.items.borrow().iter() {
            let start = buffer.iter_at_mark(&item.at);
            draft.text.push_str(&buffer.text(&previous, &start, true));
            let offset = start.offset() - paste_chars;
            let content = match &item.body {
                Body::Text(fold) => {
                    previous = buffer.iter_at_mark(&fold.end);
                    paste_chars += previous.offset() - start.offset();
                    Content::Text(buffer.text(&start, &previous, true).into())
                }
                Body::Image(id) => {
                    previous = start;
                    Content::Image(id.clone())
                }
            };
            draft.pastes.push((offset, content));
        }
        draft
            .text
            .push_str(&buffer.text(&previous, &buffer.end_iter(), true));
        draft
    }

    pub fn images(&self) -> Vec<String> {
        self.items
            .borrow()
            .iter()
            .filter_map(|item| match &item.body {
                Body::Image(id) => Some(id.clone()),
                Body::Text(_) => None,
            })
            .collect()
    }

    /// Bytes the attached images take of the turn's shared image limit.
    pub fn image_bytes(&self) -> u64 {
        self.images()
            .iter()
            .filter_map(|id| super::runtime::pasted_image_path(id)?.metadata().ok())
            .map(|info| info.len())
            .sum()
    }
}

pub(super) async fn read_image(clipboard: &gdk::Clipboard, budget: u64) -> Result<String> {
    let texture = clipboard
        .read_texture_future()
        .await
        .context("Could not read the clipboard image.")?
        .context("The clipboard contains no image.")?;
    save_texture(texture, budget).await
}

/// Saves a pasted or dropped image as a PNG of at most `budget` bytes.
pub(super) async fn save_texture(texture: gdk::Texture, budget: u64) -> Result<String> {
    // Same decode bound as a dropped file; larger images are shrunk below.
    let pixels =
        u64::try_from(texture.width()).unwrap_or(0) * u64::try_from(texture.height()).unwrap_or(0);
    ensure!(
        pixels * 4 <= MAX_DECODE_BYTES,
        "This image is too large to attach."
    );
    gio::spawn_blocking(move || {
        let mut png = texture.save_to_png_bytes().to_vec();
        if png.len() as u64 > budget || pixels > MAX_PIXELS {
            let image = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
                .context("Could not read the image.")?;
            png = encode_png(image, budget)?;
        }
        super::runtime::save_pasted_image(&png)
    })
    .await
    .map_err(|_| anyhow!("Could not save the image."))?
}

/// The local file a dropped or copied entry names. GTK's macOS backend percent-encodes the
/// scheme of the paths Finder offers, as `file%3A///…`, which leaves a file with no path.
pub(super) fn local_file(file: gio::File) -> gio::File {
    if file.path().is_some() {
        return file;
    }
    match file.uri().strip_prefix("file%3A") {
        Some(rest) => gio::File::for_uri(&format!("file:{rest}")),
        None => file,
    }
}

/// Whether `file` names a local image this build can decode, judged by its extension.
pub(super) fn is_image_file(file: &gio::File) -> bool {
    file.path()
        .and_then(|path| image::ImageFormat::from_path(path).ok())
        .is_some_and(|format| format.reading_enabled())
}

/// Decodes a dropped or copied image file and saves it as a pasted PNG of at most `budget` bytes.
pub(super) async fn read_image_file(file: gio::File, budget: u64) -> Result<String> {
    let path = file
        .path()
        .context("Only local image files can be attached.")?;
    gio::spawn_blocking(move || {
        let mut reader = image::ImageReader::open(&path)
            .and_then(image::ImageReader::with_guessed_format)
            .context("Could not read the image file.")?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(MAX_DECODE_BYTES);
        reader.limits(limits);
        let image = reader.decode().map_err(|error| match error {
            image::ImageError::Limits(_) => anyhow!("This image is too large to attach."),
            _ => anyhow!("Only PNG, JPEG, GIF, WebP and BMP images can be attached."),
        })?;
        super::runtime::save_pasted_image(&encode_png(image, budget)?)
    })
    .await
    .map_err(|_| anyhow!("Could not save the image file."))?
}

/// Bounds a dropped photo's decoded pixels; larger files are refused before encoding.
const MAX_DECODE_BYTES: u64 = 256 * 1024 * 1024;
/// Matches the clipboard bound on the PNG encoder and thumbnail decoder's working memory.
const MAX_PIXELS: u64 = 16_000_000;

/// Encodes `image` as PNG, shrinking it until it has at most `MAX_PIXELS` and `budget` bytes.
fn encode_png(mut image: image::DynamicImage, budget: u64) -> Result<Vec<u8>> {
    loop {
        if u64::from(image.width()) * u64::from(image.height()) <= MAX_PIXELS {
            let mut png = Vec::new();
            image
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .context("Could not encode the image.")?;
            if png.len() as u64 <= budget {
                return Ok(png);
            }
        }
        ensure!(
            image.width().min(image.height()) >= 64,
            "This image is too large to attach."
        );
        // ponytail: re-encodes at each 3/4 step; estimate the final size first if photos feel slow.
        image = image.resize(
            image.width() * 3 / 4,
            image.height() * 3 / 4,
            image::imageops::FilterType::Triangle,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_png_shrinks_images_over_the_size_limits() {
        let noise = image::RgbImage::from_fn(1800, 1800, |x, y| {
            let seed = x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503);
            image::Rgb([seed as u8, (seed >> 8) as u8, (seed >> 16) as u8])
        });
        let max = super::super::runtime::MAX_PASTED_BYTES;
        let png = encode_png(image::DynamicImage::ImageRgb8(noise.clone()), max).unwrap();
        assert!(png.len() as u64 <= max);
        let shrunk = image::load_from_memory(&png).unwrap();
        assert!(shrunk.width() < 1800 && shrunk.width() == shrunk.height());
        // A second image gets what the first left of the shared limit.
        let rest = max - png.len() as u64;
        let second = encode_png(image::DynamicImage::ImageRgb8(noise), rest).unwrap();
        assert!(second.len() as u64 <= rest);

        let small = image::RgbImage::from_pixel(40, 30, image::Rgb([1, 2, 3]));
        let png = encode_png(image::DynamicImage::ImageRgb8(small), max).unwrap();
        assert_eq!(image::load_from_memory(&png).unwrap().width(), 40);

        let tall = image::DynamicImage::new_rgb8(5_000, 4_000);
        let png = encode_png(tall, max).unwrap();
        let shrunk = image::load_from_memory(&png).unwrap();
        assert!(u64::from(shrunk.width()) * u64::from(shrunk.height()) <= MAX_PIXELS);
    }

    #[test]
    fn a_finder_path_with_an_encoded_scheme_is_a_local_file() {
        let file = local_file(gio::File::for_uri("file%3A///tmp/My%20Shot.png"));
        assert_eq!(
            file.path().unwrap(),
            std::path::Path::new("/tmp/My Shot.png")
        );
        assert!(is_image_file(&file));
        let web = local_file(gio::File::for_uri("https://example.com/a.png"));
        assert!(web.path().is_none());
    }

    #[test]
    fn only_decodable_local_files_count_as_images() {
        assert!(is_image_file(&gio::File::for_path("/tmp/shot.PNG")));
        assert!(is_image_file(&gio::File::for_path("/tmp/photo.jpeg")));
        assert!(!is_image_file(&gio::File::for_path("/tmp/notes.txt")));
        assert!(!is_image_file(&gio::File::for_path("/tmp/photo.heic")));
        assert!(!is_image_file(&gio::File::for_uri(
            "https://example.com/a.png"
        )));
    }
}
