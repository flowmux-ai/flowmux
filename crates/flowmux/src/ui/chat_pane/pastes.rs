// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::{Cell, RefCell};

use anyhow::{anyhow, ensure, Context, Result};
use gtk::{gdk, gio, prelude::*};

#[derive(Clone)]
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
    content: Content,
    chip: gtk::Box,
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
        buffer: &gtk::TextBuffer,
        cursor: &gtk::TextIter,
        content: Content,
        remove: impl Fn(&gtk::TextMark) + 'static,
    ) {
        let at = buffer.create_mark(None, cursor, true);
        let name = match &content {
            Content::Text(text) => format!("Pasted text · {} lines", text.lines().count()),
            Content::Image(_) => "Pasted image".into(),
        };
        let chip = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        chip.add_css_class("flowmux-chat-paste");
        if let Content::Image(id) = &content {
            chip.append(&super::transcript::attachment_thumbnail(id));
        }
        chip.append(&gtk::Label::new(Some(&name)));
        let button = gtk::Button::from_icon_name("window-close-symbolic");
        button.add_css_class("flat");
        button.update_property(&[gtk::accessible::Property::Label(&format!("Remove {name}"))]);
        button.set_tooltip_text(Some(match &content {
            Content::Text(_) => "Remove pasted text",
            Content::Image(_) => "Remove pasted image",
        }));
        let mark = at.clone();
        button.connect_clicked(move |_| remove(&mark));
        chip.append(&button);
        let mut items = self.items.borrow_mut();
        let index = items.partition_point(|item| buffer.iter_at_mark(&item.at) <= *cursor);
        let previous = index.checked_sub(1).map(|index| &items[index].chip);
        self.row.insert_child_after(&chip, previous);
        items.insert(index, Paste { at, content, chip });
        self.root.set_visible(true);
    }

    pub fn remove(&self, buffer: &gtk::TextBuffer, mark: &gtk::TextMark) -> bool {
        let mut items = self.items.borrow_mut();
        let Some(index) = items.iter().position(|item| item.at == *mark) else {
            return false;
        };
        let item = items.remove(index);
        buffer.delete_mark(&item.at);
        self.row.remove(&item.chip);
        self.root.set_visible(!items.is_empty());
        true
    }

    pub fn at_cursor(&self, buffer: &gtk::TextBuffer) -> Option<gtk::TextMark> {
        if buffer.has_selection() {
            return None;
        }
        self.items
            .borrow()
            .iter()
            .rfind(|item| buffer.iter_at_mark(&item.at).offset() == buffer.cursor_position())
            .map(|item| item.at.clone())
    }

    pub fn clear(&self, buffer: &gtk::TextBuffer) {
        self.revision.set(self.revision.get().wrapping_add(1));
        for item in self.items.borrow_mut().drain(..) {
            buffer.delete_mark(&item.at);
            self.row.remove(&item.chip);
        }
        self.root.set_visible(false);
    }

    pub fn snapshot(&self, buffer: &gtk::TextBuffer) -> Vec<(i32, Content)> {
        self.items
            .borrow()
            .iter()
            .map(|item| (buffer.iter_at_mark(&item.at).offset(), item.content.clone()))
            .collect()
    }

    pub fn images(&self) -> Vec<String> {
        self.items
            .borrow()
            .iter()
            .filter_map(|item| match &item.content {
                Content::Image(id) => Some(id.clone()),
                Content::Text(_) => None,
            })
            .collect()
    }

    pub fn text(&self, buffer: &gtk::TextBuffer) -> String {
        let mut text = String::new();
        let mut previous = buffer.start_iter();
        for item in self.items.borrow().iter() {
            let Content::Text(value) = &item.content else {
                continue;
            };
            let at = buffer.iter_at_mark(&item.at);
            text.push_str(&buffer.text(&previous, &at, false));
            text.push_str(value);
            previous = at;
        }
        text.push_str(&buffer.text(&previous, &buffer.end_iter(), false));
        text
    }
}

pub(super) async fn read_image(clipboard: &gdk::Clipboard) -> Result<String> {
    let texture = clipboard
        .read_texture_future()
        .await
        .context("Could not read the clipboard image.")?
        .context("The clipboard contains no image.")?;
    save_texture(texture).await
}

/// Saves a pasted or dropped image as PNG.
pub(super) async fn save_texture(texture: gdk::Texture) -> Result<String> {
    // Bound the PNG encoder and thumbnail decoder's working memory.
    ensure!(
        i64::from(texture.width()) * i64::from(texture.height()) <= 16_000_000,
        "A pasted image must be at most 16 megapixels."
    );
    gio::spawn_blocking(move || {
        let mut png = texture.save_to_png_bytes().to_vec();
        if png.len() as u64 > super::runtime::MAX_PASTED_BYTES {
            let image = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
                .context("Could not read the image.")?;
            png = encode_png(image)?;
        }
        super::runtime::save_pasted_image(&png)
    })
    .await
    .map_err(|_| anyhow!("Could not save the image."))?
}

/// Whether `file` names a local image this build can decode, judged by its extension.
pub(super) fn is_image_file(file: &gio::File) -> bool {
    file.path()
        .and_then(|path| image::ImageFormat::from_path(path).ok())
        .is_some_and(|format| format.reading_enabled())
}

/// Decodes a dropped or copied image file and saves it as a pasted PNG.
pub(super) async fn read_image_file(file: gio::File) -> Result<String> {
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
        super::runtime::save_pasted_image(&encode_png(image)?)
    })
    .await
    .map_err(|_| anyhow!("Could not save the image file."))?
}

/// Bounds a dropped photo's decoded pixels; larger files are refused before encoding.
const MAX_DECODE_BYTES: u64 = 256 * 1024 * 1024;
/// Matches the clipboard bound on the PNG encoder and thumbnail decoder's working memory.
const MAX_PIXELS: u64 = 16_000_000;

/// Encodes `image` as PNG, shrinking it until it fits the pasted image limits.
fn encode_png(mut image: image::DynamicImage) -> Result<Vec<u8>> {
    loop {
        if u64::from(image.width()) * u64::from(image.height()) <= MAX_PIXELS {
            let mut png = Vec::new();
            image
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .context("Could not encode the image.")?;
            if png.len() as u64 <= super::runtime::MAX_PASTED_BYTES {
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
        let png = encode_png(image::DynamicImage::ImageRgb8(noise)).unwrap();
        assert!(png.len() as u64 <= super::super::runtime::MAX_PASTED_BYTES);
        let shrunk = image::load_from_memory(&png).unwrap();
        assert!(shrunk.width() < 1800 && shrunk.width() == shrunk.height());

        let small = image::RgbImage::from_pixel(40, 30, image::Rgb([1, 2, 3]));
        let png = encode_png(image::DynamicImage::ImageRgb8(small)).unwrap();
        assert_eq!(image::load_from_memory(&png).unwrap().width(), 40);

        let tall = image::DynamicImage::new_rgb8(5_000, 4_000);
        let png = encode_png(tall).unwrap();
        let shrunk = image::load_from_memory(&png).unwrap();
        assert!(u64::from(shrunk.width()) * u64::from(shrunk.height()) <= MAX_PIXELS);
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
