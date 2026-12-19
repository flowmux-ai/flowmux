// SPDX-License-Identifier: GPL-3.0-or-later
use flowmux_core::{SurfaceId, WorkspaceId, WorkspaceLocation};

pub(crate) fn format_name(
    location: &WorkspaceLocation,
    id: WorkspaceId,
    surface: SurfaceId,
) -> String {
    let base = match location {
        flowmux_core::WorkspaceLocation::Local { root_dir }
        | flowmux_core::WorkspaceLocation::Team { root_dir } => root_dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("workspace"),
        flowmux_core::WorkspaceLocation::Ssh { config } => &config.target.host,
    };
    let mut slug = String::new();
    for ch in base.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "workspace" } else { slug };
    format!(
        "{}-{}-{}",
        slug.chars().take(40).collect::<String>(),
        &id.to_string()[..4],
        &surface.to_string()[..4],
    )
}
