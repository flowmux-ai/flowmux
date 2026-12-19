// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::RefCell;
use std::ffi::CString;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

use adw::prelude::*;
use gtk::gdk;
use gtk::glib;
use gtk::subclass::prelude::ObjectSubclassIsExt;
use zip::ZipArchive;

use super::thorvg as tvg;

#[cfg(target_os = "macos")]
pub(crate) mod macos;

const MAX_VIEW_WIDTH: u32 = 1200;
const MAX_VIEW_HEIGHT: u32 = 900;
const DEFAULT_LOTTIE_WIDTH: u32 = 640;
const DEFAULT_LOTTIE_HEIGHT: u32 = 480;
const MAX_LOTTIE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_RASTER_BYTES: u64 = 64 * 1024 * 1024;

pub fn open_image_viewer(parent: &adw::ApplicationWindow, path: PathBuf) {
    let content = match load_viewer_content(&path) {
        Ok(content) => content,
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "image open failed");
            let dialog = adw::AlertDialog::new(Some("Unable to open image"), Some(&error));
            dialog.add_responses(&[("close", "Close"), ("external", "Open in Default App")]);
            dialog.set_default_response(Some("close"));
            dialog.set_close_response("close");
            dialog.connect_response(None, move |_, response| {
                if response == "external" {
                    crate::ui::file_browser::open_file(&path);
                }
            });
            dialog.present(Some(parent));
            return;
        }
    };
    let title = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Image")
        .to_string();

    let mut builder = adw::ApplicationWindow::builder()
        .title(&title)
        .default_width(800)
        .default_height(600);
    if let Some(app) = parent.application() {
        builder = builder.application(&app);
    }
    let window = builder.build();

    match content {
        ViewerContent::Static(frame) => {
            window.set_default_size(frame.width as i32, frame.height as i32);
            let picture = image_picture(&path);
            picture.set_paintable(Some(&texture_from_frame(&frame)));
            set_viewer_content(&window, &picture);
        }
        ViewerContent::Svg(frame) => {
            window.set_default_size(frame.width as i32, frame.height as i32);
            let view = SvgView::new(path, frame);
            set_viewer_content(&window, &view);
        }
        ViewerContent::Animated(renderer) => {
            let initial = renderer.borrow().frame();
            window.set_default_size(initial.width as i32, initial.height as i32);

            let picture = image_picture(&path);
            picture.set_paintable(Some(&texture_from_frame(&initial)));
            set_viewer_content(&window, &picture);

            let interval = renderer.borrow().frame_interval();
            glib::timeout_add_local(interval, {
                let renderer = renderer.clone();
                let picture = picture.clone();
                move || {
                    if picture.root().is_none() {
                        return glib::ControlFlow::Break;
                    }
                    match renderer.borrow_mut().advance() {
                        Ok(frame) => {
                            picture.set_paintable(Some(&texture_from_frame(&frame)));
                            glib::ControlFlow::Continue
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "failed to render Lottie frame");
                            glib::ControlFlow::Break
                        }
                    }
                }
            });
        }
    }

    window.present();
}

fn set_viewer_content<W: IsA<gtk::Widget>>(window: &adw::ApplicationWindow, content: &W) {
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    content.set_size_request(320, 240);
    toolbar.set_content(Some(content));
    window.set_content(Some(&toolbar));
}

fn image_picture(path: &Path) -> gtk::Picture {
    let picture = gtk::Picture::new();
    picture.set_alternative_text(path.to_str());
    picture.set_can_shrink(true);
    picture.set_content_fit(gtk::ContentFit::Contain);
    picture.set_hexpand(true);
    picture.set_vexpand(true);
    picture
}

enum ViewerContent {
    Static(RenderedFrame),
    Svg(RenderedFrame),
    Animated(Rc<RefCell<ThorvgAnimationRenderer>>),
}

fn load_viewer_content(path: &Path) -> Result<ViewerContent, String> {
    match image_kind(path) {
        // Bound decoding before handing preview pixels to ThorVG.
        ImageKind::Raster => render_raster(path).map(ViewerContent::Static),
        ImageKind::Svg => render_native(path).map(ViewerContent::Svg),
        ImageKind::Lottie => ThorvgAnimationRenderer::new(path)
            .map(|renderer| ViewerContent::Animated(Rc::new(RefCell::new(renderer)))),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImageKind {
    Raster,
    Svg,
    Lottie,
}

pub(crate) fn supports_path(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    if macos::is_lottie_json(path) {
        return true;
    }
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("svg" | "png" | "jpg" | "jpeg" | "webp" | "lottie")
    )
}

fn image_kind(path: &Path) -> ImageKind {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("svg") => ImageKind::Svg,
        Some("json") | Some("lottie") => ImageKind::Lottie,
        _ => ImageKind::Raster,
    }
}

#[derive(Clone)]
struct RenderedFrame {
    width: u32,
    height: u32,
    buffer: Vec<u32>,
}

mod svg_view {
    use super::*;
    use gtk::subclass::prelude::*;

    pub struct SvgView {
        pub path: RefCell<PathBuf>,
        pub source_size: std::cell::Cell<(u32, u32)>,
        pub texture: RefCell<Option<((u32, u32), gdk::MemoryTexture)>>,
    }

    impl Default for SvgView {
        fn default() -> Self {
            Self {
                path: RefCell::new(PathBuf::new()),
                source_size: std::cell::Cell::new((1, 1)),
                texture: RefCell::new(None),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SvgView {
        const NAME: &'static str = "FlowmuxSvgView";
        type Type = super::SvgView;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for SvgView {}

    impl WidgetImpl for SvgView {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let (width, height) = self.source_size.get();
            let natural = match orientation {
                gtk::Orientation::Horizontal => width,
                gtk::Orientation::Vertical => height,
                _ => unreachable!(),
            };
            (0, natural.min(i32::MAX as u32) as i32, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let allocation = (widget.width().max(1) as u32, widget.height().max(1) as u32);
            let display_size = fit_size_within(self.source_size.get(), allocation);
            let scale = widget.scale_factor().max(1) as u32;
            let render_size = (
                display_size.0.saturating_mul(scale),
                display_size.1.saturating_mul(scale),
            );

            let mut cached = self.texture.borrow_mut();
            if cached.as_ref().map(|(size, _)| *size) != Some(render_size) {
                match render_native_at(&self.path.borrow(), render_size) {
                    Ok(frame) => {
                        *cached = Some((render_size, texture_from_frame(&frame)));
                    }
                    Err(error) => {
                        tracing::warn!(%error, "failed to rerender SVG after resize");
                    }
                }
            }

            let Some((_, texture)) = cached.as_ref() else {
                return;
            };
            let x = (allocation.0 - display_size.0) as f32 / 2.0;
            let y = (allocation.1 - display_size.1) as f32 / 2.0;
            snapshot.append_texture(
                texture,
                &gtk::graphene::Rect::new(x, y, display_size.0 as f32, display_size.1 as f32),
            );
        }
    }
}

glib::wrapper! {
    pub struct SvgView(ObjectSubclass<svg_view::SvgView>) @extends gtk::Widget;
}

impl SvgView {
    fn new(path: PathBuf, frame: RenderedFrame) -> Self {
        let view: Self = glib::Object::new();
        let imp = view.imp();
        imp.path.replace(path);
        imp.source_size.set((frame.width, frame.height));
        imp.texture.replace(Some((
            (frame.width, frame.height),
            texture_from_frame(&frame),
        )));
        view.set_hexpand(true);
        view.set_vexpand(true);
        view
    }
}

fn raster_preview(image: image::DynamicImage) -> image::RgbaImage {
    let (width, height) = fit_size(image.width(), image.height());
    if (width, height) == (image.width(), image.height()) {
        image.into_rgba8()
    } else {
        image
            .resize_exact(width, height, image::imageops::FilterType::Triangle)
            .into_rgba8()
    }
}

fn render_raster(path: &Path) -> Result<RenderedFrame, String> {
    let mut reader = image::ImageReader::open(path)
        .map_err(|err| format!("read failed: {err}"))?
        .with_guessed_format()
        .map_err(|err| format!("format detection failed: {err}"))?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_RASTER_BYTES);
    reader.limits(limits);
    let image = reader.decode().map_err(|err| match err {
        image::ImageError::Limits(_) => {
            "This image exceeds the viewer's 64 MiB decoding limit.".to_string()
        }
        _ => format!("decode failed: {err}"),
    })?;
    let rgba = raster_preview(image);
    let (source_width, source_height) = rgba.dimensions();
    let source_pixels = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| u32::from_le_bytes(*px))
        .collect::<Vec<_>>();
    let (width, height) = fit_size(source_width, source_height);

    let _engine = ThorvgEngine::init()?;
    let mut canvas = ThorvgCanvas::new(width, height)?;
    let picture = unsafe { tvg::tvg_picture_new() };
    if picture.is_null() {
        return Err("failed to allocate ThorVG picture".to_string());
    }

    let load = unsafe {
        tvg::tvg_picture_load_raw(
            picture,
            source_pixels.as_ptr(),
            source_width,
            source_height,
            tvg::Tvg_Colorspace::TVG_COLORSPACE_ABGR8888S,
            true,
        )
    };
    if let Err(err) = check(load, "load raster pixels") {
        unsafe {
            tvg::tvg_paint_rel(picture);
        }
        return Err(err);
    }

    if let Err(err) = check(
        unsafe { tvg::tvg_picture_set_size(picture, width as f32, height as f32) },
        "set raster size",
    ) {
        unsafe {
            tvg::tvg_paint_rel(picture);
        }
        return Err(err);
    }
    if let Err(err) = check(
        unsafe { tvg::tvg_canvas_add(canvas.raw, picture) },
        "add raster",
    ) {
        unsafe {
            tvg::tvg_paint_rel(picture);
        }
        return Err(err);
    }
    canvas.render()
}

/// Load SVG through ThorVG; raster decoding uses the bounded Rust loader.
fn render_native(path: &Path) -> Result<RenderedFrame, String> {
    render_native_with_size(path, None)
}

fn render_native_at(path: &Path, size: (u32, u32)) -> Result<RenderedFrame, String> {
    render_native_with_size(path, Some(size))
}

fn render_native_with_size(
    path: &Path,
    requested_size: Option<(u32, u32)>,
) -> Result<RenderedFrame, String> {
    let path = path
        .to_str()
        .ok_or_else(|| "image path is not valid UTF-8".to_string())?;
    let path = CString::new(path).map_err(|_| "image path contains NUL byte".to_string())?;
    let _engine = ThorvgEngine::init()?;

    let picture = unsafe { tvg::tvg_picture_new() };
    if picture.is_null() {
        return Err("failed to allocate ThorVG picture".to_string());
    }

    let load = unsafe { tvg::tvg_picture_load(picture, path.as_ptr()) };
    if let Err(err) = check(load, "load image") {
        unsafe {
            tvg::tvg_paint_rel(picture);
        }
        return Err(err);
    }

    let (source_width, source_height) = picture_size(picture)
        .unwrap_or((DEFAULT_LOTTIE_WIDTH as f32, DEFAULT_LOTTIE_HEIGHT as f32));
    let (width, height) = requested_size.unwrap_or_else(|| {
        fit_size(
            (source_width.ceil() as u32).max(1),
            (source_height.ceil() as u32).max(1),
        )
    });
    let mut canvas = match ThorvgCanvas::new(width, height) {
        Ok(canvas) => canvas,
        Err(err) => {
            unsafe {
                tvg::tvg_paint_rel(picture);
            }
            return Err(err);
        }
    };

    if let Err(err) = check(
        unsafe { tvg::tvg_picture_set_size(picture, width as f32, height as f32) },
        "set image size",
    ) {
        unsafe {
            tvg::tvg_paint_rel(picture);
        }
        return Err(err);
    }

    if let Err(err) = check(
        unsafe { tvg::tvg_canvas_add(canvas.raw, picture) },
        "add image",
    ) {
        unsafe {
            tvg::tvg_paint_rel(picture);
        }
        return Err(err);
    }

    canvas.render()
}

struct ThorvgAnimationRenderer {
    // Fields drop in declaration order: the canvas releases its picture
    // reference before the animation, and the engine outlives both.
    canvas: ThorvgCanvas,
    animation: ThorvgAnimation,
    current_frame: f32,
    total_frames: f32,
    duration: f32,
    _engine: ThorvgEngine,
}

struct ThorvgAnimation(tvg::Tvg_Animation);

impl Drop for ThorvgAnimation {
    fn drop(&mut self) {
        unsafe { tvg::tvg_animation_del(self.0) };
    }
}

impl ThorvgAnimationRenderer {
    fn new(path: &Path) -> Result<Self, String> {
        let _engine = ThorvgEngine::init()?;
        let animation = unsafe { tvg::tvg_animation_new() };
        if animation.is_null() {
            return Err("failed to allocate ThorVG animation".to_string());
        }
        let animation = ThorvgAnimation(animation);

        let picture = unsafe { tvg::tvg_animation_get_picture(animation.0) };
        if picture.is_null() {
            return Err("ThorVG animation has no picture".to_string());
        }

        let data = read_lottie_data(path)?;
        let mimetype = CString::new("lottie+json").expect("static string has no NUL");
        let load = unsafe {
            tvg::tvg_picture_load_data(
                picture,
                data.as_ptr().cast(),
                data.len() as u32,
                mimetype.as_ptr(),
                std::ptr::null(),
                true,
            )
        };
        check(load, "load Lottie")?;

        let (source_width, source_height) = picture_size(picture)
            .unwrap_or((DEFAULT_LOTTIE_WIDTH as f32, DEFAULT_LOTTIE_HEIGHT as f32));
        let (width, height) = fit_size(source_width as u32, source_height as u32);
        check(
            unsafe { tvg::tvg_picture_set_size(picture, width as f32, height as f32) },
            "set Lottie size",
        )?;

        let mut canvas = ThorvgCanvas::new(width, height)?;
        // The animation and canvas each own a reference; an extra ref here
        // survives both destructors and retains the picture and renderer.
        check(
            unsafe { tvg::tvg_canvas_add(canvas.raw, picture) },
            "add Lottie",
        )?;

        let total_frames = animation_float(animation.0, tvg::tvg_animation_get_total_frame)
            .unwrap_or(0.0)
            .max(1.0);
        let duration = animation_float(animation.0, tvg::tvg_animation_get_duration)
            .unwrap_or(0.0)
            .max(0.0);

        check_frame_set(
            unsafe { tvg::tvg_animation_set_frame(animation.0, 0.0) },
            "set initial Lottie frame",
        )?;
        canvas.render()?;

        Ok(Self {
            canvas,
            animation,
            current_frame: 0.0,
            total_frames,
            duration,
            _engine,
        })
    }

    fn frame(&self) -> RenderedFrame {
        self.canvas.frame()
    }

    fn frame_interval(&self) -> Duration {
        if self.duration > 0.0 && self.total_frames > 1.0 {
            let millis = (self.duration * 1000.0 / self.total_frames).round();
            Duration::from_millis(millis.clamp(10.0, 100.0) as u64)
        } else {
            Duration::from_millis(16)
        }
    }

    fn advance(&mut self) -> Result<RenderedFrame, String> {
        self.current_frame += 1.0;
        if self.current_frame >= self.total_frames {
            self.current_frame = 0.0;
        }
        let set = unsafe { tvg::tvg_animation_set_frame(self.animation.0, self.current_frame) };
        check_frame_set(set, "set Lottie frame")?;
        self.canvas.render()
    }
}

struct ThorvgCanvas {
    raw: tvg::Tvg_Canvas,
    width: u32,
    height: u32,
    buffer: Vec<u32>,
}

impl ThorvgCanvas {
    fn new(width: u32, height: u32) -> Result<Self, String> {
        let raw =
            unsafe { tvg::tvg_swcanvas_create(tvg::Tvg_Engine_Option::TVG_ENGINE_OPTION_NONE) };
        if raw.is_null() {
            return Err("failed to allocate ThorVG canvas".to_string());
        }

        let mut canvas = Self {
            raw,
            width,
            height,
            buffer: vec![0; (width * height) as usize],
        };
        check(
            unsafe {
                tvg::tvg_swcanvas_set_target(
                    canvas.raw,
                    canvas.buffer.as_mut_ptr(),
                    width,
                    width,
                    height,
                    tvg::Tvg_Colorspace::TVG_COLORSPACE_ABGR8888,
                )
            },
            "set canvas target",
        )?;
        Ok(canvas)
    }

    fn render(&mut self) -> Result<RenderedFrame, String> {
        check(unsafe { tvg::tvg_canvas_update(self.raw) }, "update canvas")?;
        check(
            unsafe { tvg::tvg_canvas_draw(self.raw, true) },
            "draw canvas",
        )?;
        check(unsafe { tvg::tvg_canvas_sync(self.raw) }, "sync canvas")?;
        Ok(self.frame())
    }

    fn frame(&self) -> RenderedFrame {
        RenderedFrame {
            width: self.width,
            height: self.height,
            buffer: self.buffer.clone(),
        }
    }
}

impl Drop for ThorvgCanvas {
    fn drop(&mut self) {
        self.destroy();
    }
}

impl ThorvgCanvas {
    fn destroy(&mut self) {
        if self.raw.is_null() {
            return;
        }
        unsafe {
            tvg::tvg_canvas_destroy(self.raw);
        }
        self.raw = std::ptr::null_mut();
    }
}

struct ThorvgEngine;

// The ThorVG engine is a process-global, reference-counted resource. Serialize
// init/term behind a mutex and only call the C init/term at the 0<->1 edges, so
// concurrent callers (e.g. parallel tests) don't tear the engine down while
// another is mid-render. The lock is held only across the count change, never
// during rendering, so an active animation holding a `ThorvgEngine` can't
// deadlock a second image open on the same thread.
static ENGINE_REFCOUNT: Mutex<u32> = Mutex::new(0);

impl ThorvgEngine {
    fn init() -> Result<Self, String> {
        if !tvg::available() {
            return Err(
                "ThorVG is unavailable or incompatible.\n\nThe image viewer needs ThorVG \
                 with its C API and image loaders. Install or reinstall it with \
                 scripts/install-thorvg.sh and try again."
                    .to_string(),
            );
        }
        let mut count = ENGINE_REFCOUNT
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *count == 0 {
            check(unsafe { tvg::tvg_engine_init(0) }, "initialize ThorVG")?;
            load_fallback_font();
        }
        *count += 1;
        Ok(Self)
    }
}

#[cfg(target_os = "macos")]
const FALLBACK_FONTS: &[&str] = &["/System/Library/Fonts/Supplemental/Arial.ttf"];

#[cfg(not(target_os = "macos"))]
const FALLBACK_FONTS: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
];

/// ThorVG draws SVG text only with a loaded font, and uses it for any family it
/// has not loaded. Terminating the engine unloads its fonts.
fn load_fallback_font() {
    static PATHS: std::sync::OnceLock<Vec<CString>> = std::sync::OnceLock::new();
    let paths = PATHS.get_or_init(|| {
        let matched = std::process::Command::new("fc-match")
            .args(["--format=%{file}", "sans-serif:fontformat=TrueType"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok());
        matched
            .into_iter()
            .chain(FALLBACK_FONTS.iter().map(|path| path.to_string()))
            .filter(|path| Path::new(path).is_file())
            .filter_map(|path| CString::new(path).ok())
            .collect()
    });
    let loaded = paths
        .iter()
        .any(|path| check(unsafe { tvg::tvg_font_load(path.as_ptr()) }, "load font").is_ok());
    if !loaded {
        tracing::debug!("no font loaded for SVG text");
    }
}

impl Drop for ThorvgEngine {
    fn drop(&mut self) {
        let mut count = ENGINE_REFCOUNT
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *count -= 1;
        if *count == 0 {
            unsafe {
                tvg::tvg_engine_term();
            }
        }
    }
}

fn read_lottie_data(path: &Path) -> Result<Vec<u8>, String> {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lottie"))
    {
        read_dotlottie_json(path)
    } else {
        let file = File::open(path).map_err(|err| format!("open Lottie JSON failed: {err}"))?;
        let size = file
            .metadata()
            .map_err(|err| format!("inspect Lottie JSON failed: {err}"))?
            .len();
        read_lottie_json(file, size)
    }
}

fn read_lottie_json(reader: impl Read, size: u64) -> Result<Vec<u8>, String> {
    let too_large = || "Lottie JSON exceeds the 16 MiB limit".to_string();
    if size > MAX_LOTTIE_BYTES {
        return Err(too_large());
    }
    let mut data = Vec::new();
    // Check actual bytes too: a file can grow, or ZIP metadata can be wrong.
    reader
        .take(MAX_LOTTIE_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|err| format!("read Lottie JSON failed: {err}"))?;
    if data.len() as u64 > MAX_LOTTIE_BYTES {
        return Err(too_large());
    }
    Ok(data)
}

fn read_dotlottie_json(path: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|err| format!("open .lottie failed: {err}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|err| format!("read .lottie archive failed: {err}"))?;

    let mut selected = None;
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|err| format!("read .lottie entry failed: {err}"))?;
        let name = entry
            .name()
            .map_err(|err| format!("read .lottie entry name failed: {err}"))?;
        if !name.ends_with(".json") || name.ends_with("manifest.json") {
            continue;
        }

        // Select before reading so unused JSON cannot trip the size limit.
        selected = Some(index);
        if name.starts_with("animations/") {
            break;
        }
    }

    let index = selected.ok_or_else(|| "no Lottie JSON found in .lottie archive".to_string())?;
    let entry = archive
        .by_index(index)
        .map_err(|err| format!("read .lottie entry failed: {err}"))?;
    let size = entry.size();
    read_lottie_json(entry, size)
}

fn picture_size(picture: tvg::Tvg_Paint) -> Option<(f32, f32)> {
    let mut width = 0.0f32;
    let mut height = 0.0f32;
    let result = unsafe { tvg::tvg_picture_get_size(picture, &mut width, &mut height) };
    if result == tvg::Tvg_Result::TVG_RESULT_SUCCESS && width > 0.0 && height > 0.0 {
        Some((width, height))
    } else {
        None
    }
}

fn animation_float(
    animation: tvg::Tvg_Animation,
    getter: unsafe fn(tvg::Tvg_Animation, *mut f32) -> tvg::Tvg_Result,
) -> Option<f32> {
    let mut value = 0.0f32;
    let result = unsafe { getter(animation, &mut value) };
    if result == tvg::Tvg_Result::TVG_RESULT_SUCCESS {
        Some(value)
    } else {
        None
    }
}

fn texture_from_frame(frame: &RenderedFrame) -> gdk::MemoryTexture {
    let mut bytes = Vec::with_capacity(frame.buffer.len() * 4);
    for pixel in &frame.buffer {
        bytes.extend_from_slice(&pixel.to_le_bytes());
    }
    let bytes = glib::Bytes::from_owned(bytes);
    gdk::MemoryTexture::new(
        frame.width as i32,
        frame.height as i32,
        gdk::MemoryFormat::R8g8b8a8Premultiplied,
        &bytes,
        (frame.width * 4) as usize,
    )
}

fn fit_size(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (DEFAULT_LOTTIE_WIDTH, DEFAULT_LOTTIE_HEIGHT);
    }
    let scale = (MAX_VIEW_WIDTH as f32 / width as f32)
        .min(MAX_VIEW_HEIGHT as f32 / height as f32)
        .min(1.0);
    (
        ((width as f32 * scale).round() as u32).max(1),
        ((height as f32 * scale).round() as u32).max(1),
    )
}

fn fit_size_within(source: (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
    let (source_width, source_height) = source;
    let (bound_width, bound_height) = bounds;
    if source_width == 0 || source_height == 0 || bound_width == 0 || bound_height == 0 {
        return (1, 1);
    }
    let scale =
        (bound_width as f64 / source_width as f64).min(bound_height as f64 / source_height as f64);
    (
        ((source_width as f64 * scale).round() as u32).max(1),
        ((source_height as f64 * scale).round() as u32).max(1),
    )
}

fn check(result: tvg::Tvg_Result, context: &str) -> Result<(), String> {
    if result == tvg::Tvg_Result::TVG_RESULT_SUCCESS {
        Ok(())
    } else {
        Err(format!("{context}: {result:?}"))
    }
}

fn check_frame_set(result: tvg::Tvg_Result, context: &str) -> Result<(), String> {
    if result == tvg::Tvg_Result::TVG_RESULT_SUCCESS
        || result == tvg::Tvg_Result::TVG_RESULT_INSUFFICIENT_CONDITION
    {
        Ok(())
    } else {
        Err(format!("{context}: {result:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn raster_preview_bounds_pixels_and_preserves_small_rgba_buffers() {
        let small = image::RgbaImage::from_pixel(32, 24, image::Rgba([17, 33, 55, 128]));
        let original = small.as_ptr();
        let preview = raster_preview(image::DynamicImage::ImageRgba8(small));
        assert_eq!(preview.as_ptr(), original);
        assert_eq!(preview.get_pixel(0, 0).0, [17, 33, 55, 128]);
        let large = image::DynamicImage::new_rgba8(2400, 1800);
        assert_eq!(raster_preview(large).dimensions(), (1200, 900));
    }

    #[test]
    fn fit_size_caps_large_images_without_upscaling() {
        assert_eq!(fit_size(2400, 1800), (1200, 900));
        assert_eq!(fit_size(320, 200), (320, 200));
        assert_eq!(
            fit_size(0, 0),
            (DEFAULT_LOTTIE_WIDTH, DEFAULT_LOTTIE_HEIGHT)
        );
    }

    #[test]
    fn fit_size_within_scales_vectors_to_the_available_space() {
        assert_eq!(fit_size_within((400, 200), (800, 600)), (800, 400));
        assert_eq!(fit_size_within((400, 200), (300, 600)), (300, 150));
    }

    #[test]
    fn internal_viewer_accepts_only_formats_its_thorvg_path_handles() {
        for path in [
            "image.svg",
            "image.png",
            "image.JPG",
            "image.jpeg",
            "image.webp",
            "animation.lottie",
        ] {
            assert!(supports_path(Path::new(path)), "{path}");
        }
        for path in ["settings.json", "manual.pdf", "movie.mp4", "archive.zip"] {
            assert!(!supports_path(Path::new(path)), "{path}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_routes_lottie_json_without_claiming_other_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("animation.JSON");
        for content in ["{}", "not json", r#"{"layers":[],"w":10,"h":10}"#] {
            std::fs::write(&path, content).unwrap();
            assert!(!supports_path(&path));
        }
        std::fs::write(
            &path,
            r#"{"v":"5.7.4","fr":30,"ip":0,"op":30,"w":10,"h":10,"layers":[]}"#,
        )
        .unwrap();
        assert!(supports_path(&path));
        File::create(&path)
            .unwrap()
            .set_len(MAX_LOTTIE_BYTES + 1)
            .unwrap();
        assert!(!supports_path(&path));
    }

    #[test]
    fn render_raster_draws_png_through_thorvg() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pixel.png");
        let image = image::RgbaImage::from_pixel(2, 1, image::Rgba([255, 0, 0, 255]));
        image.save(&path).expect("write png");

        let frame = render_raster(&path).expect("render png");

        assert_eq!((frame.width, frame.height), (2, 1));
        assert_eq!(frame.buffer.len(), 2);
        assert!(frame.buffer.iter().any(|pixel| (pixel >> 24) == 0xff));
    }

    #[test]
    fn render_raster_guesses_format_for_web_extension() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pixel.web");
        let image = image::RgbaImage::from_pixel(2, 1, image::Rgba([255, 0, 0, 255]));
        image
            .save_with_format(&path, image::ImageFormat::Png)
            .expect("write png data");

        let frame = render_raster(&path).expect("render png data");

        assert_eq!((frame.width, frame.height), (2, 1));
        assert_eq!(frame.buffer.len(), 2);
        assert!(frame.buffer.iter().any(|pixel| (pixel >> 24) == 0xff));
    }

    #[test]
    fn viewer_rejects_large_raster_before_decoding_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.png");
        // A 10,000 × 10,000 RGB header with no pixel payload.
        std::fs::write(
            &path,
            [
                137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 39, 16, 0, 0,
                39, 16, 8, 2, 0, 0, 0, 53, 44, 245, 112, 0, 0, 0, 8, 73, 68, 65, 84, 120, 156, 3,
                0, 0, 0, 0, 1, 72, 6, 137, 210, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
            ],
        )
        .unwrap();
        match load_viewer_content(&path) {
            Err(error) => assert!(error.contains("64 MiB"), "{error}"),
            Ok(_) => panic!("oversized raster accepted"),
        }
    }

    #[test]
    fn render_native_draws_vector_through_thorvg() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("vector.svg");
        std::fs::write(
        &path,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2"><rect width="4" height="2" fill="#ff0000"/></svg>"##,
    )
    .expect("write svg");

        let frame = render_native(&path).expect("render svg");

        assert_eq!((frame.width, frame.height), (4, 2));
        assert_eq!(frame.buffer.len(), 8);
        assert!(frame.buffer.iter().any(|pixel| (pixel >> 24) == 0xff));
    }

    #[test]
    fn render_native_draws_svg_text() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("text.svg");
        std::fs::write(
            &path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="120"><text x="20" y="70" font-size="40" font-family="sans-serif">Hello SVG</text></svg>"##,
        )
        .expect("write svg");

        let frame = render_native(&path).expect("render svg");

        assert!(frame.buffer.iter().any(|pixel| (pixel >> 24) != 0));
    }

    #[test]
    fn render_native_rerenders_vector_at_requested_size() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("vector.svg");
        std::fs::write(
            &path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2"><rect width="4" height="2" fill="#ff0000"/></svg>"##,
        )
        .expect("write svg");

        let frame = render_native_at(&path, (800, 400)).expect("rerender svg");

        assert_eq!((frame.width, frame.height), (800, 400));
        assert_eq!(frame.buffer.len(), 800 * 400);
        assert!(frame.buffer.iter().any(|pixel| (pixel >> 24) == 0xff));
    }

    #[test]
    fn viewer_decodes_png_through_bounded_loader() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pixel.png");
        let image = image::RgbaImage::from_pixel(2, 1, image::Rgba([255, 0, 0, 255]));
        image.save(&path).expect("write png");

        let ViewerContent::Static(frame) = load_viewer_content(&path).expect("render png") else {
            panic!("expected raster preview");
        };

        assert_eq!((frame.width, frame.height), (2, 1));
        assert_eq!(frame.buffer.len(), 2);
        assert!(frame.buffer.iter().any(|pixel| (pixel >> 24) == 0xff));
    }

    #[test]
    fn viewer_decodes_jpeg_through_bounded_loader() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pixel.jpg");
        // JPEG has no alpha channel, so encode from RGB.
        let image = image::RgbImage::from_pixel(4, 4, image::Rgb([255, 0, 0]));
        image
            .save_with_format(&path, image::ImageFormat::Jpeg)
            .expect("write jpeg");

        let ViewerContent::Static(frame) = load_viewer_content(&path).expect("render jpeg") else {
            panic!("expected raster preview");
        };

        assert_eq!((frame.width, frame.height), (4, 4));
        assert_eq!(frame.buffer.len(), 16);
        assert!(frame.buffer.iter().any(|pixel| (pixel >> 24) == 0xff));
    }

    #[test]
    fn viewer_decodes_webp_through_bounded_loader() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pixel.webp");
        let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]));
        image
            .save_with_format(&path, image::ImageFormat::WebP)
            .expect("write webp");

        let ViewerContent::Static(frame) = load_viewer_content(&path).expect("render webp") else {
            panic!("expected raster preview");
        };

        assert_eq!((frame.width, frame.height), (4, 4));
        assert_eq!(frame.buffer.len(), 16);
        assert!(frame.buffer.iter().any(|pixel| (pixel >> 24) == 0xff));
    }

    #[test]
    fn lottie_json_renderer_advances_frames() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("empty.json");
        std::fs::write(
            &path,
            r#"{"v":"5.7.4","fr":30,"ip":0,"op":30,"w":10,"h":10,"nm":"empty","ddd":0,"assets":[],"layers":[]}"#,
        )
        .expect("write lottie");

        let mut renderer = ThorvgAnimationRenderer::new(&path).expect("render lottie");
        let picture = unsafe { tvg::tvg_animation_get_picture(renderer.animation.0) };
        let references = unsafe { tvg::tvg_paint_ref(picture) };
        unsafe { tvg::tvg_paint_unref(picture, false) };
        assert_eq!(
            references, 3,
            "only the animation and canvas retain the picture"
        );
        let frame = renderer.advance().expect("advance lottie");

        assert_eq!((frame.width, frame.height), (10, 10));
        assert_eq!(frame.buffer.len(), 100);
    }

    #[test]
    fn lottie_renderer_releases_native_resources_on_read_errors() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("missing.json");
        let corrupt = dir.path().join("corrupt.lottie");
        std::fs::write(&corrupt, b"not a zip archive").expect("write corrupt archive");

        // Repeated failures exercise native ownership under LeakSanitizer.
        for _ in 0..16 {
            assert!(ThorvgAnimationRenderer::new(&missing).is_err());
            assert!(ThorvgAnimationRenderer::new(&corrupt).is_err());
        }
    }

    #[test]
    fn lottie_json_size_limit_covers_plain_compressed_and_growing_inputs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let plain = dir.path().join("large.json");
        File::create(&plain)
            .unwrap()
            .set_len(MAX_LOTTIE_BYTES + 1)
            .unwrap();
        assert!(read_lottie_data(&plain).unwrap_err().contains("16 MiB"));

        let compressed = dir.path().join("large.lottie");
        for name in ["animations/a.json", "a.json"] {
            let mut zip = zip::ZipWriter::new(File::create(&compressed).unwrap());
            zip.start_file(
                name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
            std::io::copy(
                &mut std::io::repeat(b' ').take(MAX_LOTTIE_BYTES + 1),
                &mut zip,
            )
            .unwrap();
            zip.finish().unwrap();
            assert!(compressed.metadata().unwrap().len() < MAX_LOTTIE_BYTES / 100);
            assert!(read_lottie_data(&compressed)
                .unwrap_err()
                .contains("16 MiB"));
        }

        // Do not trust the initial size when the stream produces more bytes.
        assert!(read_lottie_json(std::io::repeat(b' '), 0)
            .unwrap_err()
            .contains("16 MiB"));
        assert_eq!(read_lottie_json(&b"{}"[..], 2).unwrap(), b"{}");
    }

    #[test]
    fn dotlottie_reader_ignores_oversized_unselected_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("sample.lottie");
        let animation = br#"{"v":"5.7.4","fr":30}"#;
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);

        for names in [
            ["themes/large.json", "animations/a.json"],
            ["animations/a.json", "themes/large.json"],
            // Without animations/, preserve selection of the last fallback.
            ["themes/large.json", "a.json"],
        ] {
            let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
            for name in names {
                zip.start_file(name, options).unwrap();
                if name == "themes/large.json" {
                    std::io::copy(
                        &mut std::io::repeat(b' ').take(MAX_LOTTIE_BYTES + 1),
                        &mut zip,
                    )
                    .unwrap();
                } else {
                    zip.write_all(animation).unwrap();
                }
            }
            zip.finish().unwrap();

            assert_eq!(read_dotlottie_json(&path).unwrap(), animation, "{names:?}");
        }
    }

    #[test]
    fn dotlottie_reader_extracts_animation_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("sample.lottie");
        let file = File::create(&path).expect("create lottie");
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);

        zip.start_file("manifest.json", options)
            .expect("manifest entry");
        zip.write_all(br#"{"animations":[{"id":"a"}]}"#)
            .expect("manifest");
        zip.start_file("animations/a.json", options)
            .expect("animation entry");
        zip.write_all(br#"{"v":"5.7.4","fr":30}"#)
            .expect("animation");
        zip.finish().expect("finish zip");

        let data = read_dotlottie_json(&path).expect("read dotlottie");

        assert_eq!(data, br#"{"v":"5.7.4","fr":30}"#);
    }
}
