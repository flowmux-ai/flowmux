// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows uses this desktop's ConPTY host. Only PTYs created by agent run
//! are manageable. A normal terminal or a reused PID is never a target.
use super::*;
use serde_json::{json, Value};

impl Session {
    fn can_force_stop(&self) -> bool {
        self.stop_requested
            .is_some_and(|at| at.elapsed().as_secs() >= 5)
    }

    fn interrupt_managed(&self) -> Result<()> {
        self.input
            .try_send(InputChunk {
                renderer: false,
                bytes: vec![3],
                receipt: None,
            })
            .map_err(|_| anyhow!("Terminal input unavailable"))
    }
}

impl Host {
    pub fn managed_packet(&mut self, q: &Value) -> Result<Value> {
        let action = q["action"].as_str().context("Missing agent operation")?;
        let pane: Option<PaneId> = serde_json::from_value(q["pane"].clone())?;
        if let Some(p) = pane {
            let w = &self.state.spaces[self.state.pane(p)?];
            ensure!(
                w.ssh.is_none() && w.background.is_none(),
                "Select a visible local pane"
            );
        }
        if action == "run" {
            let argv: Vec<String> = serde_json::from_value(q["argv"].clone())?;
            let (program, args) = argv.split_first().context("Expected executable")?;
            ensure!(!argv.iter().any(|a| a.contains('\0')), "Invalid argument");
            let background = q["background"] == true;
            let launch = self.open(
                OpenSpec {
                    managed: Some(worker::Command::resolve(program)?),
                    args: args.to_vec(),
                    name: Some("Managed terminal".into()),
                    pane: pane.filter(|_| !background),
                    cwd: Some(serde_json::from_value(q["cwd"].clone())?),
                    background,
                    ..Default::default()
                },
                None,
                None,
            )?;
            return Ok(
                json!({"instance":launch.id,"pane":launch.pane,"pid":self.state.pids[&launch.id]}),
            );
        }
        let owned = self
            .sessions
            .iter()
            .filter_map(|(&id, s)| s.managed.then_some(id))
            .collect::<Vec<_>>();
        if action == "ls" || (action == "handoff" && q["instance"].is_null()) {
            let mut rows = vec![];
            for id in owned {
                let (index, pane) = self.state.locate(id)?;
                rows.push(json!({"instance":id,"pid":self.state.pids[&id],"pane":pane,
                    "background":self.state.spaces[index].background.is_some(),
                    "stopping":self.sessions[&id].stop_requested.is_some(),
                    "force_terminate_allowed":self.sessions[&id].can_force_stop()}));
            }
            return Ok(json!({"executions":rows}));
        }
        if action == "stop-host" || action == "terminate" {
            let targets = if action == "terminate" {
                let id = serde_json::from_value(q["instance"].clone())?;
                ensure!(owned.contains(&id), "Unknown managed execution");
                vec![id]
            } else {
                owned
            };
            let force = q["force"] == true;
            if force {
                // Validate the whole set before closing anything. A new job started
                // during the grace period must never be swept into a forced stop.
                ensure!(
                    targets.iter().all(|id| self.sessions[id].can_force_stop()),
                    "Request a stop and wait five seconds before forcing termination"
                );
                for &id in &targets {
                    self.state.close(id);
                }
                self.publish()?;
            } else {
                for id in &targets {
                    let session = self.sessions.get_mut(id).unwrap();
                    if session.stop_requested.is_none() {
                        session.interrupt_managed()?;
                        session.stop_requested = Some(std::time::Instant::now());
                    }
                }
            }
            return Ok(if force {
                json!({"stopped":targets.len()})
            } else {
                json!({"requested":targets.len()})
            });
        }
        let id: SurfaceId = serde_json::from_value(q["instance"].clone())?;
        ensure!(owned.contains(&id), "Unknown managed execution");
        match action {
            "interrupt" => self.sessions[&id].interrupt_managed()?,
            "open" | "handoff" => {
                if action == "handoff" {
                    ensure!(pane.is_some(), "Run handoff inside a terminal");
                }
                let (index, current) = self.state.locate(id)?;
                if let Some(target) = pane.filter(|p| *p != current) {
                    ensure!(
                        self.state.spaces[index].background.is_some()
                            || (action == "handoff" && q["move"] == true),
                        "Execution already has a view. Use handoff --move to transfer it"
                    );
                    self.state.move_tab(id, target, usize::MAX)?;
                } else {
                    self.state.activate(id)?;
                }
                self.publish()?;
            }
            _ => anyhow::bail!("Unknown agent operation"),
        }
        Ok(json!({"ok":null}))
    }

    #[cfg(windows)]
    pub fn managed_teams(&mut self, q: &Value) -> Result<Value> {
        let count = serde_json::from_value::<u8>(q["count"].clone())?.clamp(1, 8);
        let args: Vec<String> = serde_json::from_value(q["args"].clone())?;
        let root: PathBuf = serde_json::from_value(q["root"].clone())?;
        let mut pane = None;
        let mut workspace = None;
        for i in 0..count {
            let ctx = self.open(
                OpenSpec {
                    managed: Some(worker::Command::resolve("claude")?),
                    args: args.clone(),
                    name: Some("claude-teams".into()),
                    cwd: Some(root.clone()),
                    pane,
                    direction: pane.map(|_| {
                        if i % 2 == 1 {
                            SplitDirection::Vertical
                        } else {
                            SplitDirection::Horizontal
                        }
                    }),
                    ..Default::default()
                },
                None,
                None,
            )?;
            self.sessions.get_mut(&ctx.id).unwrap().managed = false;
            pane = Some(ctx.pane);
            workspace = Some(ctx.workspace);
        }
        Ok(json!({"workspace_created":{"id":workspace}}))
    }
}
#[cfg(all(unix, test))]
#[test]
fn managed_lifecycle_never_targets_an_ordinary_terminal() {
    let (mut host, _events) = crate::tests::test_host();
    host.shell = Some(worker::shell("cat").unwrap());
    let local = host.open(OpenSpec::default(), None, None).unwrap();
    let run =
        json!({"action":"run","argv":["/bin/cat"],"background":true,"cwd":std::env::temp_dir()});
    let instance = host.managed_packet(&run).unwrap()["instance"].clone();
    let ls = json!({"action":"ls"});
    let rows = host.managed_packet(&ls).unwrap();
    assert_eq!(rows["executions"][0]["background"], true);
    assert_eq!(host.state.current, Some(local.workspace));
    assert!(host
        .managed_packet(&json!({"action":"terminate","instance":local.id}))
        .is_err());
    host.managed_packet(&json!({"action":"open","instance":instance,"pane":local.pane}))
        .unwrap();
    let after = host.managed_packet(&ls).unwrap();
    assert_eq!(after["executions"][0]["pid"], rows["executions"][0]["pid"]);
    assert_eq!(after["executions"][0]["background"], false);
    host.managed_packet(&json!({"action":"interrupt","instance":instance}))
        .unwrap();
    host.managed_packet(&json!({"action":"terminate","instance":instance}))
        .unwrap();
    let force = json!({"action":"terminate","instance":instance,"force":true});
    assert!(host.managed_packet(&force).is_err());
    let expire = |host: &mut Host| {
        for session in host.sessions.values_mut().filter(|s| s.managed) {
            session.stop_requested =
                Some(std::time::Instant::now() - std::time::Duration::from_secs(6));
        }
    };
    expire(&mut host);
    host.managed_packet(&force).unwrap();
    host.managed_packet(&run).unwrap();
    let force_all = json!({"action":"stop-host","force":true});
    assert!(host.managed_packet(&force_all).is_err());
    assert_eq!(
        host.managed_packet(&json!({"action":"stop-host"})).unwrap()["requested"],
        1
    );
    expire(&mut host);
    host.managed_packet(&run).unwrap();
    assert!(host.managed_packet(&force_all).is_err());
    assert_eq!(host.sessions.len(), 3);
    expire(&mut host);
    let stopped = host.managed_packet(&force_all).unwrap();
    assert_eq!(stopped["stopped"], 2);
    assert_eq!(host.sessions.len(), 1);
    assert!(host.sessions.contains_key(&local.id));
}
