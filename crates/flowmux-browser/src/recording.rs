// SPDX-License-Identifier: GPL-3.0-or-later
//! FFmpeg options shared by both browser recording CLIs.
use std::{
    path::Path,
    process::{Command, Stdio},
};

pub fn encoder(frames: &Path, output: &Path, (width, height): (u32, u32), legacy: bool) -> Command {
    let align = if legacy { "" } else { ":force_divisible_by=2" };
    let fit = format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease{align},pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1"
    );
    // Older Windows concat readers resolve names against the process
    // directory when the manifest has a drive prefix and backslashes.
    let mut encoder = Command::new("ffmpeg");
    encoder
        .current_dir(frames)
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
        .arg(output)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    encoder
}

pub fn unsupported_options(message: &str) -> bool {
    message.contains("Unrecognized option 'fps_mode'")
        || message.contains("Option 'force_divisible_by' not found")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_encoder_keeps_variable_timing_without_modern_options() {
        for legacy in [false, true] {
            let command = encoder(Path::new("."), Path::new("out.mp4"), (508, 704), legacy);
            let args: Vec<_> = command.get_args().map(|s| s.to_str().unwrap()).collect();
            let sync = if legacy { "-vsync" } else { "-fps_mode" };
            assert!(args.windows(2).any(|pair| pair == [sync, "vfr"]));
            assert_eq!(
                args.iter().any(|s| s.contains("force_divisible_by")),
                !legacy
            );
        }
    }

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
