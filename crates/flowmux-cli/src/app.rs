// SPDX-License-Identifier: GPL-3.0-or-later
//! GTK's `flowmux` opened the app when run without a command. The desktop
//! packages ship this CLI as `flowmux` inside the app, so find the app from
//! the CLI's real path and start it instead of printing usage.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// True for `flowmux` with no arguments or only `--first-screen`.
pub fn requested(argv0: &Path, args: &[OsString]) -> bool {
    argv0.file_stem().is_some_and(|name| name == "flowmux")
        && (args.is_empty() || (args.len() == 1 && args[0] == "--first-screen"))
}

/// The app executable for a CLI at `<app>/resources/app/bin/cli/flowmux`,
/// or `Flowmux.app` for `Flowmux.app/Contents/Resources/app/bin/cli/flowmux`.
fn app(cli: &Path) -> Option<PathBuf> {
    // Older DMGs expose their commands directly under Contents/MacOS.
    if cli.parent()?.ends_with("Contents/MacOS") {
        let bundle = cli.ancestors().nth(3)?;
        return bundle
            .join("Contents/MacOS/FlowmuxDesktop")
            .is_file()
            .then(|| bundle.to_owned());
    }
    let root = cli.ancestors().nth(5)?;
    let tail: PathBuf = cli.strip_prefix(root).ok()?.parent()?.into();
    if !tail.eq(Path::new("Resources/app/bin/cli")) && !tail.eq(Path::new("resources/app/bin/cli"))
    {
        return None;
    }
    let candidate = if root.file_name()? == "Contents" {
        root.parent()?.to_owned()
    } else {
        root.join("flowmux-desktop")
    };
    candidate.exists().then_some(candidate)
}

/// Preserve the standalone reader's synchronous --render-png exit status.
pub fn markdown(args: &[OsString]) -> anyhow::Result<()> {
    let root = app(&std::env::current_exe()?.canonicalize()?)
        .ok_or_else(|| anyhow::anyhow!("Flowmux desktop is missing"))?;
    let binary = if root.extension().is_some_and(|ext| ext == "app") {
        root.join("Contents/MacOS/FlowmuxDesktop")
    } else {
        root
    };
    let mut command = std::process::Command::new(binary);
    command.arg("--flowmux-md-viewer").args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec().into())
    }
    #[cfg(not(unix))]
    std::process::exit(command.status()?.code().unwrap_or(1));
}

/// Replace this process with the app, or return when no app is installed.
pub fn launch(args: &[OsString]) -> anyhow::Result<()> {
    let Some(app) = std::env::current_exe()
        .and_then(|exe| exe.canonicalize())
        .ok()
        .and_then(|exe| app(&exe))
    else {
        return Ok(());
    };
    let mut command = if app.extension().is_some_and(|ext| ext == "app") {
        let mut open = std::process::Command::new("open");
        open.arg("-a").arg(&app).arg("--args");
        open
    } else {
        std::process::Command::new(&app)
    };
    command.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(anyhow::Error::from(command.exec()).context(format!("launch {}", app.display())))
    }
    #[cfg(not(unix))]
    std::process::exit(command.status()?.code().unwrap_or(1));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_packaged_app_from_its_cli() {
        let dir = tempfile::tempdir().unwrap();
        let linux = dir.path().join("opt/resources/app/bin/cli/flowmux");
        std::fs::create_dir_all(linux.parent().unwrap()).unwrap();
        assert_eq!(app(&linux), None);
        std::fs::write(dir.path().join("opt/flowmux-desktop"), "").unwrap();
        assert_eq!(app(&linux), Some(dir.path().join("opt/flowmux-desktop")));
        let mac = dir
            .path()
            .join("Flowmux.app/Contents/Resources/app/bin/cli/flowmux");
        std::fs::create_dir_all(mac.parent().unwrap()).unwrap();
        assert_eq!(app(&mac), Some(dir.path().join("Flowmux.app")));
        let old = dir.path().join("Flowmux.app/Contents/MacOS/flowmux");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(old.with_file_name("FlowmuxDesktop"), "").unwrap();
        assert_eq!(app(&old), Some(dir.path().join("Flowmux.app")));
        assert_eq!(app(&dir.path().join("target/debug/flowmux")), None);
    }

    #[test]
    fn only_bare_flowmux_opens_the_app() {
        let flowmux = Path::new("/usr/bin/flowmux");
        assert!(requested(flowmux, &[]));
        assert!(requested(flowmux, &["--first-screen".into()]));
        assert!(!requested(flowmux, &["tree".into()]));
        assert!(!requested(Path::new("flowmuxctl"), &[]));
    }
}
