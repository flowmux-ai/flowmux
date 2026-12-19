// SPDX-License-Identifier: GPL-3.0-or-later
//! Bake the GTK room and the pixels each occupant changes, including foreground
//! occlusion. This keeps the desktop build independent of GTK and Cairo.
#![allow(dead_code, unused_imports)]
mod ui {
    pub mod agent_office {
        mod character;
        mod layout;
        mod props;
        mod scene;
        mod sprite;
        mod theme;
        use flowmux_core::AgentStatus::*;
        use gtk::cairo::{Context, Format, ImageSurface};
        use gtk::{cairo, glib};
        use props::Daylight;
        use std::{fs::File, rc::Rc};
        const SCALE: i32 = 2;
        const WIDTH: i32 = 44 * SCALE;
        const HEIGHT: i32 = 60 * SCALE;
        const FRAMES: i32 = 4;
        const SEATS: i32 = 4;

        pub const DESIGNS: usize = theme::DESIGNS;
        pub fn bake(design: usize) {
            let plan = Rc::new(layout::Plan::fit(SEATS as usize, design, layout::ASPECT));
            let width = plan.width.ceil() as i32 * SCALE;
            let height = plan.height.ceil() as i32 * SCALE;
            let clocks: Vec<_> = plan
                .items
                .iter()
                .filter(|i| i.kind == layout::Kind::Clock)
                .collect();
            let positions: Vec<_> = clocks.iter().map(|i| [i.x * 2., i.y * 2.]).collect();
            let paint = |bg: &scene::Background, actors: &[&scene::Actor], frame, x, y, w, h| {
                let surface = ImageSurface::create(Format::ARgb32, w, h).unwrap();
                let cr = Context::new(&surface).unwrap();
                cr.translate(-f64::from(x), -f64::from(y));
                cr.scale(2., 2.);
                scene::draw_room(
                    &cr,
                    &plan,
                    actors,
                    &scene::Extras {
                        visitors: vec![],
                        pizza: None,
                    },
                    frame,
                    (0, 0),
                    2.,
                    Some(bg),
                );
                // Hands are drawn from local time by the desktop, not baked into the art.
                for item in &clocks {
                    let face = props::item_sprite(item, design, Daylight::Day);
                    sprite::paint(&cr, &face, item.x, item.y);
                }
                let mut pixels = Vec::new();
                surface
                    .with_data(|bytes| pixels.extend_from_slice(bytes))
                    .unwrap();
                pixels
            };
            let bg = scene::Background::new(&plan, 2., Daylight::Day).unwrap();
            let base = paint(&bg, &[], 0, 0, 0, width, height);
            // Only the current background is loaded. Reuse identical lighting
            // variants (e.g. enclosed rooms) and the same compact pose sheet.
            let mut skies = Vec::new();
            let mut lights = Vec::new();
            for hour in [5, 7, 17, 19] {
                let daylight = Daylight::at(hour);
                let back = scene::Background::new(&plan, 2., daylight).unwrap();
                let art = paint(&back, &[], 0, 0, 0, width, height);
                let index = skies
                    .iter()
                    .position(|other| other == &art)
                    .unwrap_or_else(|| {
                        skies.push(art);
                        skies.len() - 1
                    });
                lights.push(index);
            }
            for (i, art) in skies.into_iter().enumerate() {
                save(&format!("{design}-{i}"), width, height, art);
            }
            let statuses = [Working, Blocked, Done, Idle, Unknown];
            let name = theme::design_name(design);
            let count = statuses.len() as i32 * SEATS;
            let mut frames = Vec::new();
            print!("{{\"design\":{design},\"name\":{name:?},\"width\":{width},\"height\":{height},\"clocks\":{positions:?},\"lights\":{lights:?},\"sprites\":[");
            for i in 0..count {
                let slot = (i / statuses.len() as i32) as usize;
                let mut actor = scene::Actor::new(
                    slot,
                    design * 7 + slot,
                    statuses[i as usize % statuses.len()],
                    plan.clone(),
                );
                actor.advance(0.2, true);
                let x =
                    (actor.position.0.round() as i32 * SCALE - WIDTH / 2).clamp(0, width - WIDTH);
                let y = (actor.position.1.round() as i32 * SCALE - 54 * SCALE)
                    .clamp(0, height - HEIGHT);
                if i > 0 {
                    print!(",");
                }
                let mut indices = Vec::new();
                for f in 0..FRAMES {
                    let mut patch = paint(&bg, &[&actor], f as u32, x, y, WIDTH, HEIGHT);
                    for row in 0..HEIGHT {
                        for col in 0..WIDTH {
                            let start = ((row * WIDTH + col) * 4) as usize;
                            let pixel = &mut patch[start..start + 4];
                            let src = (((row + y) * width + x + col) * 4) as usize;
                            if pixel == &base[src..src + 4] {
                                pixel.fill(0);
                            }
                        }
                    }
                    let index = frames
                        .iter()
                        .position(|other| other == &patch)
                        .unwrap_or_else(|| {
                            frames.push(patch);
                            frames.len() - 1
                        });
                    indices.push(index);
                }
                let [cx, cy] = [
                    actor.position.0.round() as i32 * SCALE,
                    actor.position.1.round() as i32 * SCALE,
                ];
                print!("[{x},{y},{cx},{cy},{indices:?}]");
            }
            let cols = (frames.len() as f64).sqrt().ceil() as usize;
            let rows = frames.len().div_ceil(cols);
            print!("],\"sheet\":[{cols},{rows},{WIDTH},{HEIGHT}]}}");
            let stride = WIDTH as usize * 4;
            let mut atlas = vec![0; rows * cols * HEIGHT as usize * stride];
            for (i, frame) in frames.iter().enumerate() {
                for (row, pixels) in frame.chunks_exact(stride).enumerate() {
                    let start = ((i / cols * HEIGHT as usize + row) * cols + i % cols) * stride;
                    atlas[start..start + stride].copy_from_slice(pixels);
                }
            }
            save(
                &design.to_string(),
                cols as i32 * WIDTH,
                rows as i32 * HEIGHT,
                atlas,
            );
        }
        fn save(name: &str, width: i32, total: i32, mut atlas: Vec<u8>) {
            for p in atlas.chunks_exact_mut(4) {
                let alpha = u32::from(p[3]);
                p.swap(0, 2);
                if alpha > 0 && alpha < 255 {
                    for c in &mut p[..3] {
                        *c = (u32::from(*c) * 255 / alpha).min(255) as u8;
                    }
                }
            }
            let out = File::create(format!("apps/desktop/office/{name}.png")).unwrap();
            let mut encoder = png::Encoder::new(out, width as u32, total as u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&atlas)
                .unwrap();
        }
    }
}
fn main() {
    print!("[");
    for i in 0..ui::agent_office::DESIGNS {
        if i > 0 {
            println!(",");
        }
        ui::agent_office::bake(i);
    }
    println!("]");
}
