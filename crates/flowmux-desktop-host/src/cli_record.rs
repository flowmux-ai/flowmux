// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded viewport recording through surface-pinned captures, as in flowmuxctl.
use super::*;
use std::time::{Duration, Instant};

struct Frames(PathBuf);
impl Drop for Frames {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn record(
    pane: &str,
    surface: Option<&str>,
    path: &std::path::Path,
    seconds: u64,
    fps: u32,
) -> Result<Value> {
    let path = std::path::absolute(path)?;
    ensure!(
        path.extension().is_some_and(|ext| ext == "mp4"),
        "recording path must end in .mp4"
    );
    ensure!(!path.try_exists()?, "recording destination already exists");
    let tree = exchange(packet(json!({"verb":"workspace_tree"}))?)?;
    let tab = tree["tree"]["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|w| w["panes"].as_array().into_iter().flatten())
        .find(|p| p["id"] == pane)
        .and_then(|p| {
            p["tabs"].as_array()?.iter().find(|t| match surface {
                Some(id) => t["id"] == id,
                None => t["active"] == true,
            })
        })
        .context("recording tab does not exist")?;
    ensure!(tab["kind"] == "browser", "recording requires a browser tab");
    let surface = tab["id"].clone();
    let frames =
        Frames(std::env::temp_dir().join(format!("flowmux-record-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&frames.0)?;
    let started = Instant::now();
    let duration = Duration::from_secs(seconds);
    let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
    let mut captured = Vec::new();
    let mut dimensions = None;
    let mut bytes = 0;
    while started.elapsed() < duration {
        let name = format!("{:04}.png", captured.len());
        let frame = frames.0.join(&name);
        let response = exchange(packet(
            json!({"verb":"browser_on_surface","surface":surface,
            "request":{"verb":"browser_screenshot","pane":pane,"path":frame,"full_page":false,"element":null}}),
        )?)?;
        ensure!(
            response.get("browser_result").is_some(),
            "browser capture failed: {response}"
        );
        let data = std::fs::read(&frame)?;
        ensure!(
            data.starts_with(b"\x89PNG\r\n\x1a\n") && data.len() >= 24,
            "browser capture is not a PNG"
        );
        let width = u32::from_be_bytes(data[16..20].try_into()?);
        let height = u32::from_be_bytes(data[20..24].try_into()?);
        ensure!(
            width > 0 && height > 0 && u64::from(width) * u64::from(height) <= 16 * 1024 * 1024,
            "browser recording frame exceeds the 64 MiB pixel budget"
        );
        dimensions.get_or_insert((width + width % 2, height + height % 2));
        bytes += data.len();
        ensure!(
            bytes <= 256 * 1024 * 1024,
            "browser recording exceeds the 256 MiB frame budget"
        );
        captured.push((name, started.elapsed()));
        let next = interval
            .mul_f64((started.elapsed().as_secs_f64() / interval.as_secs_f64()).floor() + 1.0)
            .min(duration);
        std::thread::sleep(next.saturating_sub(started.elapsed()));
    }
    ensure!(!captured.is_empty(), "browser recording contains no frames");
    // Actual capture times preserve playback speed when snapshots miss a sampling deadline.
    captured[0].1 = Duration::ZERO;
    let elapsed = started.elapsed();
    let mut manifest = String::from("ffconcat version 1.0\n");
    for (index, (name, at)) in captured.iter().enumerate() {
        let end = captured.get(index + 1).map_or(elapsed, |frame| frame.1);
        manifest += &format!("file '{name}'\nduration {:.6}\n", (end - *at).as_secs_f64());
    }
    manifest += &format!("file '{}'\n", captured.last().unwrap().0);
    std::fs::write(frames.0.join("frames.txt"), manifest)?;
    let (width, height) = dimensions.unwrap();
    let output = frames.0.join("out.mp4");
    let deadline = Instant::now() + Duration::from_secs(30);
    // Older FFmpeg builds can encode H.264 but reject newer option names.
    // Reuse the same timestamps, even-sized output and timeout for both attempts.
    for legacy in [false, true] {
        let align = if legacy { "" } else { ":force_divisible_by=2" };
        let fit = format!(
            "scale={width}:{height}:force_original_aspect_ratio=decrease{align},pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1"
        );
        // Older Windows concat readers resolve names against the process
        // directory when the manifest has a drive prefix and backslashes.
        let mut encoder = std::process::Command::new("ffmpeg")
            .current_dir(&frames.0)
            .args(["-nostdin", "-v", "error", "-y", "-f", "concat", "-i"])
            .arg("frames.txt")
            .args([
                "-an",
                "-vf",
                &fit,
                if legacy { "-vsync" } else { "-fps_mode" },
                "vfr",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
            ])
            .args([
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                "-f",
                "mp4",
            ])
            .arg("out.mp4")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::fs::File::create(frames.0.join("errors.txt"))?)
            .spawn()
            .context("browser recording requires ffmpeg with the libx264 encoder on PATH")?;
        let status = loop {
            if let Some(status) = encoder.try_wait()? {
                break status;
            }
            if Instant::now() > deadline {
                let _ = encoder.kill();
                let _ = encoder.wait();
                anyhow::bail!("browser recording encoder timed out");
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        if status.success() {
            break;
        }
        let message = std::fs::read_to_string(frames.0.join("errors.txt")).unwrap_or_default();
        if !legacy && unsupported_options(&message) && Instant::now() < deadline {
            continue;
        }
        anyhow::bail!(
            "browser recording encoder failed: {}",
            message.chars().take(8192).collect::<String>()
        );
    }
    // Never replace a file that appeared while recording.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .context("could not save recording without replacing an existing file")?;
    std::fs::copy(&output, &path)?;
    Ok(
        json!({"path":path,"surface":surface,"frames":captured.len(),"seconds":elapsed.as_secs_f64()}),
    )
}

fn unsupported_options(message: &str) -> bool {
    message.contains("Unrecognized option 'fps_mode'")
        || message.contains("Option 'force_divisible_by' not found")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_encoder_retry_only_applies_to_unsupported_options() {
        assert!(unsupported_options("Unrecognized option 'fps_mode'."));
        assert!(unsupported_options(
            "[Parsed_scale_0] Option 'force_divisible_by' not found"
        ));
        assert!(!unsupported_options("Unknown encoder 'libx264'"));
        assert!(!unsupported_options("No space left on device"));
    }
}
