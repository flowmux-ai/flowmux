// SPDX-License-Identifier: GPL-3.0-or-later
//! Reuse the GTK parser without linking the desktop notification service into the CLI.
use super::*;
#[path = "../../flowmux-notify/src/osc.rs"]
mod osc;
#[allow(dead_code)] // The PTY's full-reset callback is unrelated to the CLI stream.
#[path = "../../flowmux-notify/src/stream.rs"]
mod stream;

pub fn notify_stream(pane: Option<&str>) -> Result<()> {
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let mut buf = [0; 4096];
    let pending = std::cell::RefCell::new(Vec::new());
    let mut parser = stream::OscExtractor::new(|s| {
        if let Some(note) = osc::parse_osc(s) {
            pending.borrow_mut().push(note);
        }
    });
    loop {
        let count = input.read(&mut buf)?;
        if count == 0 {
            return Ok(());
        }
        output.write_all(&buf[..count])?;
        output.flush()?;
        parser.feed(&buf[..count]);
        for note in pending.borrow_mut().drain(..) {
            let response = exchange(request(Action::Notify {
                title: note.title,
                text: Some(note.body),
                body: None,
                level: serde_json::to_value(note.level)?
                    .as_str()
                    .context("Invalid notification level")?
                    .to_owned(),
                pane: pane.map(str::to_owned),
            })?)?;
            if let Some(error) = response["error"]["message"].as_str() {
                eprintln!("notify failed: {error}");
            }
        }
    }
}

pub fn list_browsers() {
    use flowmux_cookies::source::BrowserId;
    let found = flowmux_cookies::import::discover_profiles();
    for id in [
        BrowserId::Firefox,
        BrowserId::Chrome,
        BrowserId::Chromium,
        BrowserId::Brave,
        BrowserId::Edge,
        BrowserId::Arc,
    ] {
        if cfg!(windows) && id != BrowserId::Firefox {
            continue;
        }
        println!(
            "{:8}  detected={}",
            id.slug(),
            found.profiles.iter().any(|p| p.browser == id)
        );
    }
}

#[derive(Subcommand)]
pub enum Theme {
    /// Show the theme file read by the desktop.
    Path,
    /// Import a Ghostty theme file for the next launch.
    Import { src: PathBuf },
}

pub fn theme(action: &Theme) -> Result<()> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    #[cfg(windows)]
    let config = config.or_else(|| std::env::var_os("APPDATA").map(PathBuf::from));
    #[cfg(unix)]
    let config = config.or_else(|| {
        std::env::var_os("HOME").map(|p| {
            PathBuf::from(p).join(if cfg!(target_os = "macos") {
                "Library/Application Support"
            } else {
                ".config"
            })
        })
    });
    let dir = config
        .context("Missing configuration directory")?
        .join("flowmux");
    let path = dir.join("theme");
    match action {
        Theme::Path => println!("{}  exists={}", path.display(), path.is_file()),
        Theme::Import { src } => {
            let meta = std::fs::metadata(src)?;
            ensure!(
                meta.is_file() && meta.len() <= 1024 * 1024,
                "Expected a theme file up to 1 MiB"
            );
            let data = std::fs::read_to_string(src)?;
            std::fs::create_dir_all(&dir)?;
            ensure!(!path.is_symlink(), "Refusing to replace a linked theme");
            // Publish only a complete file, even when the source is the current theme.
            let temp = dir.join(format!(".theme-{}", uuid::Uuid::new_v4()));
            let mut file = std::fs::File::create_new(&temp)?;
            let written = file.write_all(data.as_bytes());
            drop(file);
            if let Err(error) = written.and_then(|_| std::fs::rename(&temp, &path)) {
                let _ = std::fs::remove_file(temp);
                return Err(error.into());
            }
            println!("imported  {} → {}", src.display(), path.display());
            println!("Select User theme file in Options and restart Flowmux.");
        }
    }
    Ok(())
}
