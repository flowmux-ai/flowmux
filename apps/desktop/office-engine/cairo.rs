// SPDX-License-Identifier: GPL-3.0-or-later
//! The subset used by the shared room renderer. Surfaces live in the
//! worker, and only newly baked pixel art crosses the Wasm boundary.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Debug)]
pub enum Error {
    InvalidSize,
    NoMemory,
}
pub enum Format {
    ARgb32,
}
pub enum Filter {
    Nearest,
    Good,
}
pub enum Extend {
    Repeat,
}
type Result<T = ()> = std::result::Result<T, Error>;
impl Format {
    pub fn stride_for_width(self, w: u32) -> Result<i32> {
        i32::try_from(w.saturating_mul(4)).map_err(|_| Error::InvalidSize)
    }
}
#[link(wasm_import_module = "canvas")]
extern "C" {
    fn allocate(w: i32, h: i32) -> u32;
    fn release(id: u32);
    fn upload(id: u32, p: *const u8);
    fn density(id: u32, scale: f64);
    fn save(id: u32);
    fn restore(id: u32);
    fn translate(id: u32, x: f64, y: f64);
    fn scale(id: u32, x: f64, y: f64);
    fn blit(id: u32, src: u32, x: f64, y: f64, alpha: f64, smooth: bool);
    fn color(id: u32, r: f64, g: f64, b: f64, a: f64);
    fn rectangle(id: u32, x: f64, y: f64, w: f64, h: f64);
    fn fill(id: u32);
    fn tile(id: u32, src: u32, x: f64, y: f64);
    fn glow(id: u32, x: f64, y: f64, r: f64);
    fn stop(id: u32, t: f64, r: f64, g: f64, b: f64, a: f64);
    fn arc(id: u32, x: f64, y: f64, r: f64, start: f64, end: f64);
}
struct Surface {
    id: u32,
    w: i32,
    h: i32,
    scale: Cell<f64>,
    pixels: RefCell<Vec<u8>>,
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe { release(self.id) }
    }
}
#[derive(Clone)]
pub struct ImageSurface(Rc<Surface>);
impl ImageSurface {
    pub fn create(_: Format, w: i32, h: i32) -> Result<Self> {
        if w <= 0 || h <= 0 {
            return Err(Error::InvalidSize);
        }
        let id = unsafe { allocate(w, h) };
        if id == 0 {
            return Err(Error::NoMemory);
        }
        Ok(Self(Rc::new(Surface {
            id,
            w,
            h,
            scale: Cell::new(1.),
            pixels: RefCell::default(),
        })))
    }
    pub fn width(&self) -> i32 {
        self.0.w
    }
    pub fn height(&self) -> i32 {
        self.0.h
    }
    pub fn stride(&self) -> i32 {
        self.0.w * 4
    }
    pub fn to_raw_none(&self) -> u32 {
        self.0.id
    }
    pub fn data(&mut self) -> Result<std::cell::RefMut<'_, Vec<u8>>> {
        let mut data = self.0.pixels.borrow_mut();
        data.resize((self.stride() * self.height()) as usize, 0);
        Ok(data)
    }
    pub fn mark_dirty(&self) {
        let pixels = self.0.pixels.take();
        unsafe { upload(self.0.id, pixels.as_ptr()) }
    }
    pub fn device_scale(&self) -> (f64, f64) {
        let s = self.0.scale.get();
        (s, s)
    }
    pub fn set_device_scale(&self, x: f64, y: f64) {
        assert_eq!(x, y);
        self.0.scale.set(x);
        unsafe { density(self.0.id, x) }
    }
}
pub struct Context {
    id: u32,
    source: Cell<(u32, f64, f64)>,
    smooth: Cell<bool>,
}
impl Context {
    pub fn output(id: u32) -> Self {
        Self {
            id,
            source: Cell::default(),
            smooth: Cell::default(),
        }
    }
    pub fn new(surface: &ImageSurface) -> Result<Self> {
        Ok(Self::output(surface.0.id))
    }
    pub fn status(&self) -> Result {
        Ok(())
    }
    pub fn save(&self) -> Result {
        unsafe { save(self.id) }
        Ok(())
    }
    pub fn restore(&self) -> Result {
        unsafe { restore(self.id) }
        Ok(())
    }
    pub fn scale(&self, x: f64, y: f64) {
        unsafe { scale(self.id, x, y) }
    }
    pub fn translate(&self, x: f64, y: f64) {
        unsafe { translate(self.id, x, y) }
    }
    pub fn source(&self) -> &Self {
        self
    }
    pub fn set_filter(&self, filter: Filter) {
        self.smooth.set(matches!(filter, Filter::Good))
    }
    pub fn set_source_surface(&self, s: &ImageSurface, x: f64, y: f64) -> Result {
        self.source.set((s.0.id, x, y));
        Ok(())
    }
    pub fn paint(&self) -> Result {
        self.paint_with_alpha(1.)
    }
    pub fn paint_with_alpha(&self, alpha: f64) -> Result {
        let (src, x, y) = self.source.get();
        unsafe { blit(self.id, src, x, y, alpha, self.smooth.get()) }
        Ok(())
    }
    pub fn set_source_rgb(&self, r: f64, g: f64, b: f64) {
        self.set_source_rgba(r, g, b, 1.)
    }
    pub fn set_source_rgba(&self, r: f64, g: f64, b: f64, a: f64) {
        unsafe { color(self.id, r, g, b, a) }
    }
    pub fn set_source(&self, p: &impl Pattern) -> Result {
        p.apply(self.id);
        Ok(())
    }
    pub fn rectangle(&self, x: f64, y: f64, w: f64, h: f64) {
        unsafe { rectangle(self.id, x, y, w, h) }
    }
    pub fn arc(&self, x: f64, y: f64, r: f64, start: f64, end: f64) {
        unsafe { arc(self.id, x, y, r, start, end) }
    }
    pub fn fill(&self) -> Result {
        unsafe { fill(self.id) }
        Ok(())
    }
}
pub trait Pattern {
    fn apply(&self, id: u32);
}
#[derive(Default, Copy, Clone)]
pub struct Matrix(f64, f64);
impl Matrix {
    pub fn new(a: f64, b: f64, c: f64, d: f64, x: f64, y: f64) -> Self {
        assert_eq!((a, b, c, d), (1., 0., 0., 1.));
        Self(x, y)
    }
}
pub struct SurfacePattern(u32, Cell<Matrix>);
impl SurfacePattern {
    pub fn create(s: &ImageSurface) -> Self {
        Self(s.0.id, Cell::default())
    }
    pub fn set_extend(&self, _: Extend) {}
    pub fn set_filter(&self, _: Filter) {}
    pub fn set_matrix(&self, m: Matrix) {
        self.1.set(m)
    }
}
impl Pattern for SurfacePattern {
    fn apply(&self, id: u32) {
        let Matrix(x, y) = self.1.get();
        unsafe { tile(id, self.0, -x, -y) }
    }
}
pub struct RadialGradient(f64, f64, f64, RefCell<Vec<[f64; 5]>>);
impl RadialGradient {
    pub fn new(x: f64, y: f64, start: f64, u: f64, v: f64, r: f64) -> Self {
        assert_eq!((x, y, start), (u, v, 0.));
        Self(x, y, r, RefCell::default())
    }
    pub fn add_color_stop_rgba(&self, t: f64, r: f64, g: f64, b: f64, a: f64) {
        self.3.borrow_mut().push([t, r, g, b, a])
    }
}
impl Pattern for RadialGradient {
    fn apply(&self, id: u32) {
        unsafe { glow(id, self.0, self.1, self.2) }
        for &[t, r, g, b, a] in self.3.borrow().iter() {
            unsafe { stop(id, t, r, g, b, a) }
        }
    }
}
