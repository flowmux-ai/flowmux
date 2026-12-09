// SPDX-License-Identifier: GPL-3.0-or-later
//! Crash-safe replacement of settings and state files: write a PID-suffixed
//! temporary file next to the target, fsync it, then rename it into place.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

/// Write the replacement for `path` to `<path stem>.tmp.<pid>`, creating the
/// parent directory, and fsync it. The caller renames it into place, possibly
/// after staging several files. The temporary file is removed on failure.
pub fn stage<E: From<io::Error>>(
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<(), E>,
) -> Result<PathBuf, E> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("tmp.{}", std::process::id()));
    let result = (|| -> Result<(), E> {
        let mut file = File::create(&temporary)?;
        write(&mut file)?;
        file.sync_all()?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(temporary),
        Err(error) => {
            let _ = std::fs::remove_file(&temporary);
            Err(error)
        }
    }
}

/// Replace `path` with what `write` produces, atomically.
pub fn replace<E: From<io::Error>>(
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<(), E>,
) -> Result<(), E> {
    let temporary = stage(path, write)?;
    std::fs::rename(&temporary, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    #[test]
    fn replace_publishes_whole_file_and_cleans_up_failures() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/state.json");
        super::replace::<std::io::Error>(&path, |file| file.write_all(b"one")).unwrap();
        super::replace::<std::io::Error>(&path, |file| file.write_all(b"two")).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");

        let failed = super::replace(&path, |file| {
            file.write_all(b"partial")?;
            Err(std::io::Error::other("serializer failed"))
        });
        assert!(failed.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        let leftovers = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(leftovers, 1, "temporary file must not remain");
    }
}
