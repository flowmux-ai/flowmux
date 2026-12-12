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
        use std::{fs::File, rc::Rc};
        const SCALE: i32 = 2;
        const WIDTH: i32 = 44 * SCALE;
        const HEIGHT: i32 = 60 * SCALE;
        const FRAMES: i32 = 4;
        const SEATS: i32 = 4;

        pub const DESIGNS: usize = theme::DESIGNS;
        pub fn bake(design: usize) {
            let plan = Rc::new(layout::Plan::fit(SEATS as usize, design, 1.65));
            let width = plan.width.ceil() as i32 * SCALE;
            let height = plan.height.ceil() as i32 * SCALE;
            let bg = scene::Background::new(&plan, 2., props::Daylight::Day).unwrap();
            let paint = |actors: &[&scene::Actor], frame, x, y, w, h| {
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
                    (10, 30),
                    2.,
                    Some(&bg),
                );
                let mut pixels = Vec::new();
                surface
                    .with_data(|bytes| pixels.extend_from_slice(bytes))
                    .unwrap();
                pixels
            };
            let base = paint(&[], 0, 0, 0, width, height);
            let statuses = [Working, Blocked, Done, Idle, Unknown];
            let name = theme::design_name(design);
            let columns = width / (FRAMES * WIDTH);
            let count = statuses.len() as i32 * SEATS;
            let total = height + (count + columns - 1) / columns * HEIGHT;
            let mut atlas = base.clone();
            atlas.resize((total * width * 4) as usize, 0);
            print!("{{\"design\":{design},\"name\":{name:?},\"width\":{width},\"height\":{height},\"total\":{total},\"sprites\":[");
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
                let sx = i % columns * WIDTH * FRAMES;
                let sy = height + i / columns * HEIGHT;
                if i > 0 {
                    print!(",");
                }
                print!("[{x},{y},{sx},{sy},{WIDTH},{HEIGHT}]");
                for f in 0..FRAMES {
                    let patch = paint(&[&actor], f as u32, x, y, WIDTH, HEIGHT);
                    for row in 0..HEIGHT {
                        for col in 0..WIDTH {
                            let start = ((row * WIDTH + col) * 4) as usize;
                            let pixel = &patch[start..start + 4];
                            let src = (((row + y) * width + x + col) * 4) as usize;
                            if pixel != &base[src..src + 4] {
                                let dest =
                                    (((row + sy) * width + sx + f * WIDTH + col) * 4) as usize;
                                atlas[dest..dest + 4].copy_from_slice(pixel);
                            }
                        }
                    }
                }
            }
            print!("]}}");
            for p in atlas.chunks_exact_mut(4) {
                let alpha = u32::from(p[3]);
                p.swap(0, 2);
                if alpha > 0 && alpha < 255 {
                    for c in &mut p[..3] {
                        *c = (u32::from(*c) * 255 / alpha).min(255) as u8;
                    }
                }
            }
            let out = File::create(format!("apps/desktop/office/{design}.png")).unwrap();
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
