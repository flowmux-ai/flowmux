// SPDX-License-Identifier: GPL-3.0-or-later
//! Keep DOM traversal, element identity checks and trusted-input receipts
//! identical to the GTK controller. Only the local main process receives
//! these scripts. No renderer command accepts executable source.
use super::*;
use flowmux_browser::{
    input::{KeyStroke, PointerAction},
    scripts as js,
};
use flowmux_core::PlacementStrategy;
use serde_json::{json, Value};

fn string<'a>(q: &'a Value, name: &str) -> Result<&'a str> {
    q[name].as_str().ok_or_else(|| anyhow!("Missing {name}"))
}

pub fn open(layout: &mut Layout, q: &Value) -> Result<Value> {
    let url = string(q, "url")?;
    ensure!(
        url.starts_with("http://") || url.starts_with("https://") || url == "about:blank",
        "Invalid browser URL"
    );
    let from: PaneId = if q["target_pane"].is_null() {
        layout
            .spaces
            .iter()
            .find(|w| Some(w.id) == layout.current)
            .ok_or_else(|| anyhow!("No focused workspace"))?
            .focus
    } else {
        serde_json::from_value(q["target_pane"].clone())?
    };
    let direction: SplitDirection = serde_json::from_value(q["direction"].clone())?;
    let index = layout.pane(from)?;
    let space = &mut layout.spaces[index];
    ensure!(space.background.is_none(), "Workspace is in the background");
    let tab = PaneSurface::browser("Browser", url.into());
    let (pane, placement) = if let Some(sibling) = space.root.find_right_sibling_browser_leaf(from)
    {
        space
            .root
            .add_surface_to_leaf(sibling, tab)
            .ok_or_else(|| anyhow!("No browser pane"))?;
        (sibling, PlacementStrategy::ReuseRightSibling)
    } else {
        let content = PaneContent::Tabs {
            active: tab.id,
            surfaces: vec![tab],
        };
        let pane = space
            .root
            .split_leaf(from, direction, 0.5, content)
            .ok_or_else(|| anyhow!("No source pane"))?;
        (pane, PlacementStrategy::SplitRight)
    };
    Ok(json!({"pane":pane,"placement_strategy":placement}))
}

pub fn title(
    layout: &mut Layout,
    titles: &mut HashMap<SurfaceId, String>,
    id: SurfaceId,
    title: String,
) -> bool {
    let Ok((index, pane)) = layout.locate(id) else {
        return false;
    };
    let root = &mut layout.spaces[index].root;
    if !matches!(
        root.find_surface_ref(pane, id).map(|s| &s.kind),
        Some(flowmux_core::SurfaceKind::Browser { .. })
    ) {
        return false;
    }
    titles.insert(id, title.clone());
    root.set_surface_title_auto(pane, id, title)
}

// The child WebContents is already navigating. Leave restoration blank until
// the main process has observed and sanitized the committed URL.
pub fn popup(layout: &mut Layout, source: SurfaceId, id: SurfaceId) -> Result<()> {
    ensure!(layout.locate(id).is_err(), "Duplicate popup ID");
    let (index, pane) = layout.locate(source)?;
    let space = &mut layout.spaces[index];
    ensure!(
        space.background.is_none()
            && space.root.active_surface_id(pane) == Some(source)
            && matches!(
                space.root.find_surface_ref(pane, source).map(|s| &s.kind),
                Some(flowmux_core::SurfaceKind::Browser { .. })
            ),
        "Popup opener is no longer an active browser"
    );
    let mut tab = PaneSurface::browser("Browser", "about:blank".into());
    tab.id = id;
    space
        .root
        .add_surface_to_leaf(pane, tab)
        .ok_or_else(|| anyhow!("No browser pane"))?;
    space.focus = pane;
    Ok(())
}

// A popup can close itself long after it was created. Restore its opener only
// in the same leaf, without switching workspaces, panes or background tabs.
pub fn return_to_opener(layout: &mut Layout, id: SurfaceId, source: SurfaceId) {
    let Ok((index, pane)) = layout.locate(id) else {
        return;
    };
    let root = &mut layout.spaces[index].root;
    if root.active_surface_id(pane) == Some(id)
        && [id, source].iter().all(|tab| {
            matches!(
                root.find_surface_ref(pane, *tab).map(|s| &s.kind),
                Some(flowmux_core::SurfaceKind::Browser { .. })
            )
        })
    {
        root.set_active_surface(pane, source);
    }
}

pub fn script(q: &Value, selector: Option<&str>) -> Result<Value> {
    let verb = string(q, "verb")?;
    let scoped = |target: &str, body: String| -> Result<String> {
        Ok(js::with_ref(
            target,
            selector.ok_or_else(|| anyhow!("Take a fresh snapshot"))?,
            &body,
        ))
    };
    let text = |key| string(q, key);
    let wrap = |code: &str| format!("(async()=>{{{code}}})()");
    let code = match verb {
        "browser_pointer" | "browser_drag" => {
            let (geometry, action) = if verb == "browser_drag" {
                let from = serde_json::from_value(q["from"].clone())?;
                let to: [f64; 2] = serde_json::from_value(q["to"].clone())?;
                (
                    js::drag_target(from, to),
                    PointerAction::Drag {
                        to_x: to[0],
                        to_y: to[1],
                    },
                )
            } else {
                let click = match text("action")? {
                    "hover" => PointerAction::Hover,
                    "click" => PointerAction::Click,
                    "dblclick" => PointerAction::DoubleClick,
                    _ => anyhow::bail!("Unknown pointer action"),
                };
                (
                    js::coordinate_target(
                        serde_json::from_value(q["x"].clone())?,
                        serde_json::from_value(q["y"].clone())?,
                        matches!(click, PointerAction::Hover),
                    ),
                    click,
                )
            };
            return Ok(
                json!({"code":wrap(&js::prepare_pointer_input(&geometry,action)),
                "finish":wrap(js::FINISH_POINTER_INPUT_JS),"cancel":js::CANCEL_POINTER_INPUT_JS}),
            );
        }
        "browser_snapshot" => js::snapshot_with_options(&json!({})),
        "browser_inspect" => js::snapshot_with_options(&q["options"]),
        "browser_count" => js::count_selector(text("selector")?),
        "browser_read" => {
            let query = &q["query"];
            let within = query["within"]
                .as_str()
                .or_else(|| query["target"].as_str());
            let script = js::page_read(query, within.is_some());
            if let Some(id) = within {
                scoped(id, script)?
            } else {
                script
            }
        }
        "browser_scroll_pages" => {
            let pages = q["pages"]
                .as_f64()
                .ok_or_else(|| anyhow!("Expected page count"))?;
            let script = js::scroll_pages(pages, q["within"].is_string());
            if let Some(id) = q["within"].as_str() {
                scoped(id, script)?
            } else {
                script
            }
        }
        "browser_type" => {
            return Ok(
                json!({"code":js::prepare_text_input(text("text")?),"finish":js::finish_text_input()}),
            )
        }
        "browser_press" => {
            let key = KeyStroke::parse(text("key")?).map_err(anyhow::Error::msg)?;
            return Ok(
                json!({"code":js::prepare_key_input(&key),"finish":wrap(js::FINISH_KEY_INPUT_JS),
            "key":key.key,"event":key.event_key(),"modifiers":{"control":key.control,"alt":key.alt,"shift":key.shift,"meta":key.meta}}),
            );
        }
        _ => {
            let target = text("target")?;
            let s = selector.ok_or_else(|| anyhow!("Missing element ref"))?;
            let code = match verb {
                "browser_screenshot" => js::element_capture(s),
                "browser_media" => js::media(s, &q["action"].to_string()),
                "browser_fill" => js::fill_by_selector(s, text("value")?),
                "browser_select" => js::select_option_by_selector(s, text("value")?),
                "browser_text" => js::text_of_selector(s),
                "browser_value" => js::value_of_selector(s),
                "browser_attr" => js::attr_of_selector(s, text("name")?),
                "browser_focus" => js::focus_by_selector(s),
                "browser_blur" => js::blur_by_selector(s),
                "browser_check" => js::check_by_selector(s),
                "browser_uncheck" => js::uncheck_by_selector(s),
                "browser_is_visible" => js::is_visible_selector(s),
                "browser_is_enabled" => js::is_enabled_selector(s),
                "browser_is_checked" => js::is_checked_selector(s),
                "browser_scroll" => js::scroll_by_selector(
                    s,
                    serde_json::from_value(q["x"].clone())?,
                    serde_json::from_value(q["y"].clone())?,
                ),
                "browser_hover" | "browser_click" | "browser_dbl_click" => {
                    let action = match verb {
                        "browser_click" => PointerAction::Click,
                        "browser_hover" => PointerAction::Hover,
                        _ => PointerAction::DoubleClick,
                    };
                    let geometry = scoped(target, js::pointer_target(s, verb == "browser_hover"))?;
                    return Ok(
                        json!({"code":wrap(&js::prepare_pointer_input(&geometry,action)),
                    "finish":wrap(js::FINISH_POINTER_INPUT_JS),"cancel":js::CANCEL_POINTER_INPUT_JS}),
                    );
                }
                _ => anyhow::bail!("Unsupported browser command"),
            };
            scoped(target, code)?
        }
    };
    Ok(json!({"code":code}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn browser_reuses_sibling_and_keeps_terminal_focus() {
        let mut l = Layout::default();
        let term = l.add(None, None).unwrap();
        let q =
            json!({"url":"https://example.test/","direction":"vertical","target_pane":term.pane});
        let first = open(&mut l, &q).unwrap();
        let next = open(&mut l, &q).unwrap();
        assert_eq!(first["placement_strategy"], "split_right");
        assert_eq!(next["placement_strategy"], "reuse_right_sibling");
        assert_eq!(next["pane"], first["pane"]);
        assert_eq!(l.spaces[0].focus, term.pane);
        assert_eq!(l.spaces[0].root.active_surface_id(term.pane), Some(term.id));
        assert!(open(
            &mut l,
            &json!({"url":"file:///outside","direction":"vertical"})
        )
        .is_err());
    }
    #[test]
    fn popup_uses_the_live_opener_pane_once() {
        let mut layout = Layout::default();
        let term = layout.add(None, None).unwrap();
        let id = SurfaceId::new();
        assert!(popup(&mut layout, term.id, id).is_err());
        let reply = open(
            &mut layout,
            &json!({"url":"about:blank","direction":"vertical"}),
        )
        .unwrap();
        let pane = serde_json::from_value(reply["pane"].clone()).unwrap();
        let source = layout.spaces[0].root.active_surface_id(pane).unwrap();
        let mut titles = HashMap::new();
        assert!(!title(
            &mut layout,
            &mut titles,
            term.id,
            "Unrelated".into()
        ));
        assert!(title(&mut layout, &mut titles, source, "Project".into()));
        assert!(!title(&mut layout, &mut titles, source, "Project".into()));
        layout.spaces[0]
            .root
            .rename_surface(pane, source, "Pinned".into());
        assert!(!title(
            &mut layout,
            &mut titles,
            source,
            "Page changed".into()
        ));
        assert_eq!(titles[&source], "Page changed");
        assert!(!titles.contains_key(&term.id));
        popup(&mut layout, source, id).unwrap();
        assert_eq!(layout.spaces[0].root.active_surface_id(pane), Some(id));
        assert!(popup(&mut layout, source, SurfaceId::new()).is_err());
        assert!(popup(&mut layout, id, term.id).is_err());
        layout.close(id);
        assert_eq!(layout.spaces[0].root.active_surface_id(pane), Some(source));
    }
    #[test]
    fn popup_close_respects_selection_and_removed_openers() {
        let mut layout = Layout::default();
        let term = layout.add(None, None).unwrap();
        let request = json!({"url":"about:blank","direction":"vertical","target_pane":term.pane});
        let reply = open(&mut layout, &request).unwrap();
        let pane = serde_json::from_value(reply["pane"].clone()).unwrap();
        let source = layout.spaces[0].root.active_surface_id(pane).unwrap();
        open(&mut layout, &request).unwrap();
        let other = layout.spaces[0].root.active_surface_id(pane).unwrap();
        assert_ne!(source, other);
        for case in ["return", "background", "gone"] {
            let child = SurfaceId::new();
            layout.activate(source).unwrap();
            popup(&mut layout, source, child).unwrap();
            if case == "background" {
                layout.activate(other).unwrap();
            } else if case == "gone" {
                layout.close(source);
            }
            return_to_opener(&mut layout, child, source);
            layout.close(child);
            let expected = if case == "return" { source } else { other };
            assert_eq!(
                layout.spaces[0].root.active_surface_id(pane),
                Some(expected)
            );
        }
    }
    #[test]
    fn scripts_only_accept_supported_operations() {
        assert!(script(&json!({"verb":"browser_eval","source":"alert(1)"}), None).is_err());
        assert!(script(
            &json!({"verb":"browser_fill","target":"wrong","value":"x"}),
            None
        )
        .is_err());
        let s = script(
            &json!({"verb":"browser_text","target":"@e9-42"}),
            Some("#item"),
        )
        .unwrap();
        assert!(s["code"].as_str().unwrap().contains("stale element ref"));
    }
}
