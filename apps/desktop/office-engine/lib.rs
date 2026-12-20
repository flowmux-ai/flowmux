// SPDX-License-Identifier: GPL-3.0-or-later
//! The desktop renderer uses the same plans, actor simulation, shared events
//! and drawing code as GTK. Only the host API and canvas backend differ.
#![allow(dead_code, unused_imports)]
extern crate self as flowmux_core;

mod cairo;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentStatus {
    Working,
    Blocked,
    Done,
    Idle,
    Unknown,
}
mod glib {
    #[link(wasm_import_module = "office")]
    extern "C" {
        fn random() -> f64;
    }
    pub fn random_double_range(a: f64, b: f64) -> f64 {
        a + (b - a) * unsafe { random() }
    }
    pub fn random_int_range(a: i32, b: i32) -> i32 {
        a + ((b - a) as f64 * unsafe { random() }) as i32
    }
    pub fn random_int() -> u32 {
        (4294967296. * unsafe { random() }) as u32
    }
}
#[path = "../../../shared"]
mod ui {
    mod agent_office {
        use crate::{cairo, glib, AgentStatus};
        mod character;
        mod layout;
        mod props;
        mod scene;
        mod sprite;
        mod theme;
        use layout::{Activity, Plan};
        use std::{cell::RefCell, collections::HashMap, rc::Rc};
        type SurfaceId = u32;

        struct Room {
            design: usize,
            plan: Rc<Plan>,
            planned_count: usize,
            members: Vec<SurfaceId>,
            background: Option<scene::Background>,
            event: Option<Event>,
            event_wait: f64,
        }
        struct Resident {
            actor: scene::Actor,
        }
        struct World {
            rooms: Vec<Room>,
            residents: HashMap<SurfaceId, Resident>,
            incoming: Vec<(SurfaceId, usize, AgentStatus, bool)>,
            dirty: bool,
            frame: u32,
            time: (u32, u32),
            _cache: sprite::CacheLease,
        }
        include!("../../../shared/agent_office/events.rs");

        #[link(wasm_import_module = "office")]
        extern "C" {
            fn describe(key: u32, name: *const u8, len: usize);
            fn invalidate_layout();
            fn visible_key(index: usize) -> u32;
            fn place(key: u32, left: f64, top: f64, width: f64, height: f64, scale: f64);
            fn position(key: u32, id: SurfaceId, x: f64, y: f64, flags: u32);
        }
        thread_local! {static WORLDS:RefCell<HashMap<u32,World>>=RefCell::default();}
        fn with<T>(key: u32, f: impl FnOnce(&mut World) -> T) -> T {
            WORLDS.with_borrow_mut(|all| f(all.get_mut(&key).unwrap()))
        }

        #[no_mangle]
        pub extern "C" fn designs() -> usize {
            scene::DESIGNS
        }

        #[no_mangle]
        pub extern "C" fn daylight(hour: u32) -> u32 {
            props::Daylight::at(hour) as u32
        }

        #[no_mangle]
        pub extern "C" fn arrange(count: usize, width: f64, height: f64) {
            let keys: Vec<_> = (0..count).map(|i| unsafe { visible_key(i) }).collect();
            let sizes: Vec<_> = keys
                .iter()
                .map(|&key| {
                    with(key, |world| {
                        let plan = &world.rooms[0].plan;
                        (plan.width, plan.height)
                    })
                })
                .collect();
            let (scale, boxes) = layout::arrange(
                &sizes,
                layout::Rect {
                    x: 0.,
                    y: 0.,
                    w: width,
                    h: height,
                },
            );
            for ((key, (w, h)), rect) in keys.into_iter().zip(sizes).zip(boxes) {
                unsafe {
                    place(
                        key,
                        rect.x,
                        rect.y,
                        w,
                        h,
                        if rect.w > 0. { scale } else { 0. },
                    )
                }
            }
        }

        #[no_mangle]
        pub extern "C" fn create(key: u32, design: usize, count: usize) {
            let name = scene::design_name(design);
            unsafe { describe(key, name.as_ptr(), name.len()) }
            let room = Room {
                design,
                plan: Rc::new(Plan::fit(count, design, layout::ASPECT)),
                planned_count: 0,
                members: vec![],
                background: None,
                event: None,
                event_wait: glib::random_double_range(120., 240.),
            };
            WORLDS.with_borrow_mut(|all| {
                all.insert(
                    key,
                    World {
                        rooms: vec![room],
                        residents: HashMap::new(),
                        incoming: vec![],
                        dirty: true,
                        frame: 0,
                        time: (0, 0),
                        _cache: sprite::CacheLease::new(),
                    },
                )
            });
        }
        #[no_mangle]
        pub extern "C" fn drop_room(key: u32) {
            WORLDS.with_borrow_mut(|all| all.remove(&key));
        }
        #[no_mangle]
        pub extern "C" fn hide_room(key: u32) {
            with(key, |w| {
                w.rooms[0].background.take();
                w.dirty = true;
            });
        }
        #[no_mangle]
        pub extern "C" fn departing(key: u32) -> bool {
            with(key, |w| {
                w.residents.values().any(|r| r.actor.ended.is_some())
            })
        }

        #[no_mangle]
        pub extern "C" fn member(key: u32, id: u32, style: usize, status: u32, reading: bool) {
            use AgentStatus::*;
            let state = match status {
                0 => Working,
                1 => Blocked,
                2 => Done,
                3 => Idle,
                _ => Unknown,
            };
            with(key, |w| w.incoming.push((id, style, state, reading)));
        }
        #[no_mangle]
        pub extern "C" fn sync_room(key: u32) {
            with(key, |w| {
                let r = &mut w.rooms[0];
                let initialized = r.planned_count != 0;
                for (&id, resident) in &mut w.residents {
                    if !w.incoming.iter().any(|m| m.0 == id) {
                        resident.actor.finish()
                    }
                }
                let count = r.members.len()
                    + w.incoming
                        .iter()
                        .filter(|m| !w.residents.contains_key(&m.0))
                        .count();
                if count > r.plan.capacity {
                    r.plan = Rc::new(Plan::fit(count, r.design, layout::ASPECT))
                }
                for (id, style, status, reading) in w.incoming.drain(..) {
                    if let Some(resident) = w.residents.get_mut(&id) {
                        resident.actor.set_status(status);
                        resident.actor.reading = reading;
                    } else {
                        let slot = (0..)
                            .find(|slot| !w.residents.values().any(|m| m.actor.slot == *slot))
                            .unwrap();
                        let mut actor = scene::Actor::new(slot, style, status, r.plan.clone());
                        actor.reading = reading;
                        if initialized {
                            actor.arrive()
                        }
                        r.members.push(id);
                        w.residents.insert(id, Resident { actor });
                    }
                }
                if r.members.len() != r.planned_count {
                    w.replan(0);
                    unsafe { invalidate_layout() }
                }
                w.dirty = true;
            });
        }

        #[no_mangle]
        pub extern "C" fn advance(key: u32, dt: f64, animate: bool) -> bool {
            with(key, |w| {
                if animate {
                    w.dirty |= w.run_events(dt)
                } else {
                    w.end_event(0)
                }
                let mut positions: Vec<_> = w.rooms[0]
                    .members
                    .iter()
                    .map(|id| (*id, w.residents[id].actor.position))
                    .collect();
                let mut departed = false;
                for i in 0..positions.len() {
                    let id = positions[i].0;
                    let actor = &mut w.residents.get_mut(&id).unwrap().actor;
                    let others = positions.iter().filter(|m| m.0 != id).map(|m| m.1);
                    if !animate || !actor.yield_to(dt, others) {
                        w.dirty |= actor.advance(dt, animate)
                    }
                    positions[i].1 = actor.position;
                    if actor.departed() {
                        w.residents.remove(&id);
                        departed = true
                    }
                }
                if departed {
                    w.rooms[0].members.retain(|id| w.residents.contains_key(id));
                    w.replan(0);
                    unsafe { invalidate_layout() }
                    w.dirty = true;
                }
                w.dirty
            })
        }

        // Dynamic draw only. The worker owns the backing store, including its size.
        #[no_mangle]
        pub extern "C" fn render(
            key: u32,
            target: u32,
            scale: f64,
            frame: u32,
            hour: u32,
            minute: u32,
        ) -> i32 {
            with(key, |w| {
                let r = &mut w.rooms[0];
                let light = props::Daylight::at(hour);
                if r.background
                    .as_ref()
                    .is_none_or(|bg| bg.scale != scale || bg.daylight != light)
                {
                    r.background = Some(
                        scene::Background::new(&r.plan, scale, light).expect("room background"),
                    );
                } else if !w.dirty && w.frame == frame && w.time == (hour, minute) {
                    return -1;
                }
                w.frame = frame;
                w.time = (hour, minute);
                w.dirty = false;
                w._cache.prune();
                let mut actors = Vec::with_capacity(r.members.len());
                for &id in &r.members {
                    let a = &w.residents[&id].actor;
                    let flags = u32::from(!a.idle())
                        | (u32::from(matches!(a.action(), scene::Action::Visit(_))) << 1)
                        | (u32::from(a.ended.is_some()) << 2)
                        | (u32::from(a.arrived.is_some()) << 3);
                    unsafe { position(key, id, a.position.0, a.position.1, flags) }
                    actors.push(a);
                }
                let extras = scene::Extras {
                    visitors: r
                        .event
                        .as_ref()
                        .and_then(|e| e.courier.as_ref())
                        .into_iter()
                        .collect(),
                    pizza: r.event.as_ref().and_then(|e| e.pizza),
                };
                scene::draw_room(
                    &cairo::Context::output(target),
                    &r.plan,
                    &actors,
                    &extras,
                    frame,
                    w.time,
                    scale,
                    r.background.as_ref(),
                );
                if r.event.is_none() {
                    0
                } else if extras.pizza.is_some() {
                    3
                } else if !extras.visitors.is_empty() {
                    2
                } else {
                    1
                }
            })
        }
    }
}
