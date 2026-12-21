// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use clap::CommandFactory;

fn capabilities() -> Value {
    let mut command = Cli::command();
    command.build();
    let browser = command.find_subcommand("browser").unwrap();
    let verbs: Vec<_> = browser
        .get_subcommands()
        .filter(|c| !c.is_hide_set() && c.get_name() != "help")
        .flat_map(|c| std::iter::once(c.get_name()).chain(c.get_visible_aliases()))
        .collect();
    json!({"browser_surface_targeting":true, "browser_verbs":verbs,
        "unsupported":["viewport","network-mock","screencast"], "cookie_import_browsers":["firefox"]})
}

pub fn print_capabilities(json: bool) {
    let caps = capabilities();
    if json {
        println!("{caps}");
        return;
    }
    for (key, label) in [
        ("browser_verbs", "browser verbs"),
        ("cookie_import_browsers", "cookie import browsers"),
        ("unsupported", "unsupported"),
    ] {
        println!("{label}:");
        for entry in caps[key].as_array().unwrap() {
            println!("  {}", entry.as_str().unwrap());
        }
    }
}

fn location<'a>(
    tree: &'a Value,
    surface: &str,
    pane: Option<&str>,
) -> Result<(&'a Value, &'a str)> {
    let mut found = tree["tree"]["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|w| {
            w["panes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(move |p| (w, p))
        })
        .filter(|(_, p)| {
            p["tabs"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| t["id"] == surface)
        });
    let (workspace, actual) = found
        .next()
        .context("Surface is no longer in this desktop")?;
    ensure!(
        found.next().is_none() && pane.is_none_or(|id| actual["id"] == id),
        "Ambiguous or moved agent tab"
    );
    Ok((workspace, actual["id"].as_str().context("Missing pane")?))
}

pub fn refresh_chat(action: &Action) -> Result<bool> {
    let (session, agent) = match action {
        Action::Identify { session, agent } => (session.as_deref(), agent.as_deref()),
        Action::Hooks(_) | Action::Capabilities | Action::Theme(_) | Action::ListBrowsers => {
            return Ok(false)
        }
        _ => (None, None),
    };
    let Some(chat) = chat_io::DesktopChat::current(session, agent)? else {
        return Ok(false);
    };
    let reply = exchange(packet(json!({"verb":"chat","request":{
        "op":"resolve_session","surface":chat.surface,"instance":chat.instance,
        "agent":chat.agent,"session_id":chat.session_id
    }}))?)?;
    chat.apply(&reply["chat"]["value"])?;
    Ok(true)
}

pub fn identify(session: Option<&str>, agent: Option<&str>, name: bool, json: bool) -> Result<()> {
    // Never fall back to an inherited tab or the focused pane for an agent query.
    let verified = if let Some(session) = session {
        ensure!(!session.trim().is_empty(), "Missing Codex session");
        Some(json!({"verb":"agent_surface_resolve","agent":"codex","session_id":session}))
    } else {
        agent.map(|a| json!({"verb":"agent_surface_current","agent":a}))
    };
    let (surface, pane) = if let Some(query) = verified {
        let reply = exchange(packet(query)?)?;
        let source = &reply["agent_surface"];
        (
            source["surface"]
                .as_str()
                .context("No verified agent surface")?
                .to_owned(),
            Some(
                source["pane"]
                    .as_str()
                    .context("No verified agent pane")?
                    .to_owned(),
            ),
        )
    } else {
        (
            std::env::var("FLOWMUX_SURFACE_ID").context("Run inside a Flowmux terminal")?,
            None,
        )
    };
    let tree = exchange(request(Action::Tree)?)?;
    let (w, pane) = location(&tree, &surface, pane.as_deref())?;
    let workspace = w["id"].as_str().context("Missing workspace")?;
    if name {
        let location: flowmux_core::WorkspaceLocation =
            serde_json::from_value(w["location"].clone())?;
        println!(
            "{}",
            session_name::format_name(&location, workspace.parse()?, surface.parse()?)
        );
        return Ok(());
    }
    let socket = std::env::var("FLOWMUX_SOCKET_PATH")?;
    if json {
        println!(
            "{}",
            json!({"pane":pane,"surface":surface,"workspace":workspace,"socket":socket})
        );
    } else {
        println!(
            "pane:      {pane}\nsurface:   {surface}\nworkspace: {workspace}\nsocket:    {socket}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identify_follows_a_moved_terminal_but_rejects_stale_agent_bindings() {
        let w = json!({"id":"workspace","panes":[{"id":"new","tabs":[{"id":"one"}]}]});
        let tree = json!({"tree":{"workspaces":[w]}});
        assert_eq!(location(&tree, "one", None).unwrap().1, "new");
        assert!(location(&tree, "one", Some("old")).is_err());
        assert!(location(&tree, "missing", None).is_err());
        let duplicate = json!({"tree":{"workspaces":[w,w]}});
        assert!(location(&duplicate, "one", None).is_err());
    }

    #[test]
    fn capabilities_match_visible_browser_operations() {
        let value = capabilities();
        let verbs = value["browser_verbs"].as_array().unwrap();
        assert!(verbs.contains(&json!("find")) && verbs.contains(&json!("snapshot")));
        assert!(!verbs.contains(&json!("help")));
        #[cfg(unix)]
        {
            let mut names: Vec<_> = verbs.iter().map(|v| v.as_str().unwrap()).collect();
            names.sort_unstable();
            let mut native = flowmux_ipc::protocol::BROWSER_VERBS.to_vec();
            native.sort_unstable();
            assert_eq!(names, native);
        }
    }
}
