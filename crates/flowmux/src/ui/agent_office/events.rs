// SPDX-License-Identifier: GPL-3.0-or-later
// Shared by the GTK and desktop worlds. Keep this module independent of widgets.
/// A shared moment for resting teammates: a stand-up at the whiteboard or a pizza delivery.
struct Event {
    age: f64,
    courier: Option<scene::Actor>,
    pizza: Option<(f64, f64)>,
    delivered_at: Option<f64>,
    visits: Vec<EventVisit>,
}

struct EventVisit {
    surface: SurfaceId,
    arrive_at: f64,
    leave_at: f64,
    errand: ((f64, f64), Activity),
}

impl World {
    fn replan(&mut self, index: usize) {
        self.end_event(index);
        let room = &mut self.rooms[index];
        room.background.take();
        room.planned_count = room.members.len();
        let mut capacity = room
            .members
            .iter()
            .filter_map(|id| self.residents.get(id))
            .map(|r| r.actor.slot + 1)
            .max()
            .unwrap_or(2);
        // Reclaim a mostly empty office without reshuffling seats on ordinary joins/leaves.
        let compact = capacity > room.members.len().max(3) * 2;
        if compact {
            room.members.sort_by_key(|id| self.residents[id].actor.slot);
            capacity = room.members.len();
        }
        if room.plan.capacity != capacity || room.plan.design != room.design {
            room.plan = Rc::new(Plan::fit(capacity, room.design, layout::ASPECT));
        }
        for (slot, id) in room.members.iter().enumerate() {
            if let Some(resident) = self.residents.get_mut(id) {
                let slot = if compact { slot } else { resident.actor.slot };
                resident.actor.replan(slot, room.plan.clone());
            }
        }
    }

    fn end_event(&mut self, index: usize) {
        let room = &mut self.rooms[index];
        if room.event.take().is_some() {
            for id in &room.members {
                if let Some(resident) = self.residents.get_mut(id) {
                    resident.actor.set_errand(None);
                }
            }
        }
    }

    /// Starts and runs occasional shared moments; quiet while most of the team is working.
    fn run_events(&mut self, dt: f64) -> bool {
        let mut changed = false;
        for index in 0..self.rooms.len() {
            let room = &mut self.rooms[index];
            if room.event.is_none() {
                room.event_wait -= dt;
                if room.event_wait > 0.0 {
                    continue;
                }
                room.event_wait = gtk::glib::random_double_range(120.0, 240.0);
            }
            let plan = room.plan.clone();
            let Some(event) = room.event.as_mut() else {
                let mut resting: Vec<_> = room
                    .members
                    .iter()
                    .copied()
                    .filter(|id| self.residents.get(id).is_some_and(|r| r.actor.is_resting()))
                    .collect();
                let working = room
                    .members
                    .iter()
                    .filter(|id| {
                        self.residents
                            .get(id)
                            .is_some_and(|r| r.actor.status == AgentStatus::Working)
                    })
                    .count();
                let busy = working * 2 > room.members.len();
                if busy || resting.is_empty() {
                    continue;
                }
                resting.sort_by_cached_key(|_| gtk::glib::random_int());
                resting.truncate(
                    gtk::glib::random_int_range(1, resting.len().min(3) as i32 + 1) as usize,
                );
                let standup = resting.len() >= 2 && gtk::glib::random_int_range(0, 2) == 0;
                let mut event = Event {
                    age: 0.0,
                    courier: None,
                    pizza: None,
                    delivered_at: None,
                    visits: Vec::new(),
                };
                let spots: Vec<_> = if standup {
                    let (x, y) = plan.board;
                    (0..resting.len())
                        .map(|i| {
                            if i == 0 {
                                return (plan.nearest_walkable(plan.board), Activity::Present);
                            }
                            let (row, col) = ((i - 1) / 4, (i - 1) % 4);
                            let spot = (x - 30.0 + col as f64 * 20.0, y + 22.0 + row as f64 * 18.0);
                            (plan.nearest_walkable(spot), Activity::Gaze)
                        })
                        .collect()
                } else {
                    let table = plan.tables.first().copied().unwrap_or(plan.board);
                    let front = plan.nearest_walkable((table.0, table.1 + 16.0));
                    event.courier = Some(scene::Actor::visitor(54, plan.clone(), front));
                    (0..resting.len())
                        .map(|i| {
                            let side = if i % 2 == 0 { -1.0 } else { 1.0 };
                            let spot = (
                                table.0 + side * (26.0 + (i / 2) as f64 * 14.0),
                                table.1 + 10.0,
                            );
                            (plan.nearest_walkable(spot), Activity::Snack)
                        })
                        .collect()
                };
                let mut arrive_at = 0.0;
                for (surface, errand) in resting.into_iter().zip(spots) {
                    arrive_at += gtk::glib::random_double_range(1.0, 5.0);
                    event.visits.push(EventVisit {
                        surface,
                        arrive_at,
                        leave_at: arrive_at + gtk::glib::random_double_range(14.0, 24.0),
                        errand,
                    });
                }
                room.event = Some(event);
                changed = true;
                continue;
            };
            event.age += dt;
            changed = true;
            event.visits.retain(|visit| {
                if let Some(resident) = self.residents.get_mut(&visit.surface) {
                    if event.age >= visit.leave_at {
                        if resident.actor.errand == Some(visit.errand) {
                            resident.actor.set_errand(None);
                        }
                    } else if event.age >= visit.arrive_at && event.age - dt < visit.arrive_at {
                        resident.actor.set_errand(Some(visit.errand));
                    }
                }
                event.age < visit.leave_at
            });
            if let Some(courier) = event.courier.as_mut() {
                courier.advance(dt, true);
                if courier.idle() && event.delivered_at.is_none() && courier.ended.is_none() {
                    event.pizza = plan.tables.first().copied();
                    event.delivered_at = Some(event.age);
                }
                if event.delivered_at.is_some_and(|at| event.age - at > 1.5) {
                    courier.finish();
                }
                if courier.departed() {
                    event.courier = None;
                }
            }
            if event.visits.is_empty() && event.courier.is_none() {
                self.end_event(index);
            }
        }
        changed
    }
}
