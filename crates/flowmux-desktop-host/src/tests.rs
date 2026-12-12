// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[test]
fn moving_the_last_tab_collapses_the_split_without_changing_the_tab() {
    let mut layout = Layout::default();
    let first = layout.add(None, None).unwrap();
    let other = layout
        .add(Some(first.pane), Some(SplitDirection::Vertical))
        .unwrap();
    layout.move_tab(other.id, first.pane, 0).unwrap();
    assert!(layout.pane(other.pane).is_err());
    assert_eq!(layout.spaces[0].focus, first.pane);
    assert_eq!(
        layout.spaces[0].root.active_surface_id(first.pane),
        Some(other.id)
    );
    layout.close(other.id);
    layout.close(other.id);
    assert_eq!(
        layout.spaces[0].root.active_surface_id(first.pane),
        Some(first.id)
    );
}

#[test]
fn stale_drop_keeps_the_original_and_cross_workspace_move_updates_focus() {
    let mut layout = Layout::default();
    let first = layout.add(None, None).unwrap();
    let second = layout.add(None, None).unwrap();
    assert!(layout.move_tab(first.id, PaneId::new(), 0).is_err());
    assert_eq!(layout.locate(first.id).unwrap(), (0, first.pane));
    layout.move_tab(first.id, second.pane, 1).unwrap();
    assert_eq!(layout.spaces.len(), 1);
    assert_eq!(layout.current, Some(second.workspace));
    assert_eq!(layout.locate(first.id).unwrap(), (0, second.pane));
    layout.close(second.id);
    layout.close(first.id);
    assert!(layout.current.is_none());
    assert!(layout.spaces.is_empty());
}
