// SPDX-License-Identifier: GPL-3.0-or-later
//! Team assignments live with the PTYs, never in a restored layout. A normal
//! shell, including one with an agent running inside it, is not a recipient.
use super::*;
use uuid::Uuid;

#[derive(Deserialize)]
pub struct Assignment {
    id: SurfaceId,
    epoch: String,
    prompt: String,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
enum State {
    Queued,
    Pasting,
    Sent,
    Running,
    Waiting,
    Finished,
    Interrupted,
    Unconfirmed,
    Cancelled,
}
impl State {
    fn active(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Pasting | Self::Sent | Self::Running | Self::Waiting
        )
    }
}

struct Task {
    key: Uuid,
    source: SurfaceId,
    workspace: WorkspaceId,
    target: SurfaceId,
    agent: String,
    epoch: u64,
    prompt: String,
    state: State,
    since: Instant,
    baseline: u64,
}

#[derive(Default)]
pub struct Team {
    agents: HashMap<SurfaceId, String>,
    editing: HashSet<SurfaceId>,
    jobs: Vec<Task>,
    last: Value,
    pub check_pending: bool,
}
impl Team {
    pub fn register(&mut self, id: SurfaceId, agent: String) {
        self.agents.insert(id, agent);
    }
    pub fn input(&mut self, id: SurfaceId, data: &str) {
        if !self.agents.contains_key(&id) || terminal_report(data) {
            return;
        }
        // Navigation and confirmation inside a provider wait are not a draft.
        if matches!(data, "\r" | "\x1b[A" | "\x1b[B")
            && self
                .jobs
                .iter()
                .any(|j| j.target == id && j.state == State::Waiting)
        {
            return;
        }
        // Once a user intervenes, a subsequent hook cannot reliably prove
        // which prompt was submitted. Never send another Enter on their behalf.
        for task in self.jobs.iter_mut().filter(|j| j.target == id) {
            if matches!(task.state, State::Pasting | State::Sent) {
                task.state = State::Unconfirmed;
            }
        }
        self.editing.insert(id);
    }
    pub fn started(&mut self, id: SurfaceId) {
        self.editing.remove(&id);
    }
    pub fn cancel(&mut self, key: Uuid) -> Result<()> {
        let job = self
            .jobs
            .iter_mut()
            .find(|j| j.key == key && j.state == State::Queued)
            .ok_or_else(|| anyhow!("Only queued assignments can be cancelled"))?;
        job.state = State::Cancelled;
        Ok(())
    }
}

// Xterm sends focus and cursor-position reports without keyboard input.
fn terminal_report(data: &str) -> bool {
    if matches!(data, "\x1b[I" | "\x1b[O") {
        return true;
    }
    data.strip_prefix("\x1b[")
        .and_then(|s| s.strip_suffix('R'))
        .and_then(|s| s.split_once(';'))
        .is_some_and(|(row, col)| row.parse::<u16>().is_ok() && col.parse::<u16>().is_ok())
}

fn check_prompt(text: &str) -> Result<()> {
    ensure!(
        !text.trim().is_empty() && text.len() <= 4096 && !text.chars().any(char::is_control),
        "Use one plain text line per terminal (up to 4096 bytes)"
    );
    Ok(())
}

impl Host {
    pub fn assign_team(&mut self, source: SurfaceId, tasks: Vec<Assignment>) -> Result<Value> {
        let (i, p) = self.state.locate(source)?;
        let w = &self.state.spaces[i];
        ensure!(
            w.team
                && w.root
                    .find_surface_ref(p, source)
                    .is_some_and(|t| matches!(t.kind, flowmux_core::SurfaceKind::Chat { .. })),
            "Assign from a Team chat"
        );
        let active = self.team.jobs.iter().filter(|j| j.state.active()).count();
        ensure!(
            !tasks.is_empty() && tasks.len() <= 16 && active + tasks.len() <= 64,
            "Team queue is full or batch too large"
        );
        let mut seen = HashSet::new();
        let live = activity::scan(&self.state.pids);
        let mut batch = vec![];
        for Assignment { id, epoch, prompt } in tasks {
            check_prompt(&prompt)?;
            let b = self
                .bindings
                .get(&id)
                .ok_or_else(|| anyhow!("No live terminal agent"))?;
            ensure!(
                seen.insert(id)
                    && w.find(id).is_some()
                    && b.live()
                    && b.epoch.to_string() == epoch
                    && self.team.agents.get(&id) == Some(&b.provider.name)
                    && live.get(&id) == Some(&b.provider)
                    && !self.state.ssh.contains_key(&id),
                "The terminal agent changed. Check the recipient."
            );
            ensure!(
                matches!(b.status(), "idle" | "done" | "working")
                    && !self.team.editing.contains(&id),
                "Wait for a ready agent without pending input"
            );
            batch.push(Task {
                key: Uuid::new_v4(),
                source,
                workspace: w.id,
                target: id,
                agent: b.provider.name.clone(),
                epoch: b.epoch,
                prompt,
                state: State::Queued,
                since: Instant::now(),
                baseline: 0,
            });
        }
        self.team.jobs.extend(batch);
        while self.team.jobs.len() > 96 {
            let i = self
                .team
                .jobs
                .iter()
                .position(|j| !j.state.active())
                .unwrap();
            self.team.jobs.remove(i);
        }
        Ok(json!(true))
    }

    pub fn update_team(&mut self, force: bool) -> Result<()> {
        use State::*;
        if self.team.agents.is_empty() && self.team.jobs.is_empty() {
            return Ok(());
        }
        self.team
            .agents
            .retain(|id, _| self.sessions.contains_key(id));
        self.team
            .editing
            .retain(|id| self.team.agents.contains_key(id));
        let mut occupied = HashSet::new();
        let mut live = None;
        let mut check = false;
        for job in &mut self.team.jobs {
            if !job.state.active() {
                continue;
            }
            let id = job.target;
            let valid = self.bindings.get(&id).filter(|b| {
                b.live()
                    && b.epoch == job.epoch
                    && self.state.spaces.iter().any(|w| {
                        w.id == job.workspace
                            && w.team
                            && w.find(job.source).is_some()
                            && w.find(id).is_some()
                    })
            });
            let Some(b) = valid else {
                job.state = if job.state == Queued {
                    Cancelled
                } else {
                    Unconfirmed
                };
                continue;
            };
            if !occupied.insert(id) {
                continue;
            }
            let status = b.status();
            let age = job.since.elapsed();
            match job.state {
                Sent if b.turn.start > job.baseline && matches!(status, "working" | "blocked") => {
                    job.state = if status == "blocked" {
                        Waiting
                    } else {
                        Running
                    };
                    job.baseline = b.turn.start;
                }
                Sent if age >= Duration::from_secs(15) => job.state = Unconfirmed,
                Running | Waiting => {
                    job.state = match status {
                        "done" if b.turn.interrupted => Interrupted,
                        "done" => Finished,
                        "blocked" => Waiting,
                        "working" if b.turn.start == job.baseline => Running,
                        _ => Unconfirmed,
                    };
                }
                Queued | Pasting => {
                    let ready = matches!(status, "idle" | "done");
                    if job.state == Queued && (!ready || self.team.editing.contains(&id)) {
                        continue;
                    }
                    let Some(term) = self.sessions.get(&id) else {
                        job.state = if job.state == Queued {
                            Cancelled
                        } else {
                            Unconfirmed
                        };
                        continue;
                    };
                    let paste = job.state == Queued;
                    let marker = format!("FM-{}", job.key.simple());
                    let mut data = vec![];
                    let unchanged = ready
                        && !self.team.editing.contains(&id)
                        && live
                            .get_or_insert_with(|| activity::scan(&self.state.pids))
                            .get(&id)
                            == Some(&b.provider);
                    if unchanged && paste {
                        data = format!("\x1b[200~{} [{marker}]\x1b[201~", job.prompt).into_bytes();
                        job.baseline = b.latest;
                    } else if unchanged && job.baseline == b.latest {
                        let snapshot = self.out.0.lock().unwrap().snapshot(id);
                        let visible = snapshot
                            .and_then(|bytes| offline::screen(term.size, &bytes))
                            .is_ok_and(|s| {
                                s.split_whitespace().collect::<String>().contains(&marker)
                            });
                        if visible {
                            data.push(b'\r')
                        } else if age < Duration::from_secs(5) {
                            check = true;
                            continue;
                        }
                    }
                    // Never release a renderer credit for host-originated input.
                    if data.is_empty()
                        || term
                            .input
                            .try_send(InputChunk {
                                bytes: data,
                                receipt: None,
                                team: true,
                            })
                            .is_err()
                    {
                        job.state = if paste { Cancelled } else { Unconfirmed };
                    } else {
                        job.since = Instant::now();
                        job.state = if paste { Pasting } else { Sent };
                        check |= paste;
                    }
                }
                _ => {}
            }
            if matches!(job.state, Finished | Interrupted) {
                occupied.remove(&id);
            }
            if job.state == Unconfirmed {
                self.team.editing.insert(id);
            }
        }
        if check && !self.team.check_pending {
            self.team.check_pending = true;
            let tx = self.events.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(350));
                let _ = tx.send(Event::CheckTeam);
            });
        }
        let agents: HashMap<_, _> = self
            .team
            .agents
            .iter()
            .filter_map(|(id, name)| {
                let b = self.bindings.get(id)?;
                let status = if self.team.editing.contains(id) {
                    "input"
                } else {
                    b.status()
                };
                (b.live() && b.provider.name == *name).then(|| {
                    (
                        id,
                        json!({"agent": name, "epoch": b.epoch.to_string(), "status": status}),
                    )
                })
            })
            .collect();
        let jobs: Vec<_> = self
            .team
            .jobs
            .iter()
            .rev()
            .map(|j| {
                json!({
                    "id": j.key, "source": j.source, "target": j.target,
                    "agent": j.agent, "state": j.state, "prompt": j.prompt,
                })
            })
            .collect();
        let next = json!({"teamTasks":{"agents":agents,"jobs":jobs}});
        if force || self.team.last != next {
            self.out.json(&next)?;
            self.team.last = next;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_cannot_submit_or_end_a_paste() {
        assert!(check_prompt("@codex-11223344 테스트").is_ok());
        assert!(check_prompt(&"a".repeat(4096)).is_ok());
        for bad in [
            " ",
            "\r",
            "task\nnext",
            "a\tb",
            "a\x7f",
            "a\x1b[201~",
            &"가".repeat(1366),
        ] {
            assert!(check_prompt(bad).is_err());
        }
    }

    #[test]
    fn manual_input_prevents_submit_and_only_queued_tasks_can_be_cancelled() {
        let mut team = Team::default();
        let id = SurfaceId::new();
        team.register(id, "codex".into());
        for state in [State::Pasting, State::Queued] {
            team.jobs.push(Task {
                key: Uuid::new_v4(),
                source: SurfaceId::new(),
                workspace: WorkspaceId::new(),
                target: id,
                agent: "codex".into(),
                epoch: 1,
                prompt: "task".into(),
                state,
                since: Instant::now(),
                baseline: 0,
            });
        }
        for report in ["\x1b[I", "\x1b[O", "\x1b[1;12R"] {
            team.input(id, report);
        }
        assert!(!team.editing.contains(&id));
        assert_eq!(team.jobs[0].state, State::Pasting);
        assert!(team.cancel(team.jobs[0].key).is_err());
        team.input(id, "draft");
        assert!(team.editing.contains(&id));
        assert_eq!(team.jobs[0].state, State::Unconfirmed);
        team.cancel(team.jobs[1].key).unwrap();
        assert_eq!(team.jobs[1].state, State::Cancelled);
        team.started(id);
        assert!(!team.editing.contains(&id));
        assert!(!team.jobs.iter().any(|j| j.state.active()));
    }
}
