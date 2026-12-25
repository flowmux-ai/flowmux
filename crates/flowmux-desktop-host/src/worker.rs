// SPDX-License-Identifier: GPL-3.0-or-later
//! Team workers run a single executable. Neither the role nor a caller-supplied
//! path is interpolated into a shell command or saved for automatic replay.
use super::*;
use std::path::Path;

pub struct Worker {
    pub role: String,
    pub command: Command,
}

pub enum Command {
    Direct(PathBuf),
    // npm can install just a PowerShell shim. Only fixed provider names can
    // use the existing PowerShell provider launcher.
    #[cfg(windows)]
    Provider(&'static str),
}

pub(crate) fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    {
        !path.to_string_lossy().starts_with(r"\\")
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            && path.is_file()
    }
}

impl Worker {
    pub fn new(role: &str, shell: &str) -> Result<Self> {
        ensure!(
            !role.trim().is_empty(),
            "Team worker needs an absolute directory and a role"
        );
        let command = Command::resolve(shell.trim())?;
        Ok(Self {
            role: role.into(),
            command,
        })
    }
}

/// `new-tab --shell`, resolved as GTK does: an executable path or a name on PATH.
pub fn shell(shell: &str) -> Result<PathBuf> {
    match Command::resolve(shell.trim())? {
        Command::Direct(path) => Ok(path),
        #[cfg(windows)]
        Command::Provider(_) => anyhow::bail!("shell is not executable: {shell}"),
    }
}

impl Command {
    pub fn resolve(shell: &str) -> Result<Self> {
        let path = Path::new(shell);
        ensure!(!shell.is_empty(), "shell command is empty");
        if path.is_absolute() {
            if executable(path) {
                return Ok(Self::Direct(path.into()));
            }
        } else if path
            .file_name()
            .is_some_and(|name| name == path.as_os_str())
        {
            for directory in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
                if !directory.is_absolute() {
                    continue;
                }
                let candidate = directory.join(path);
                #[cfg(windows)]
                let candidate = if path.extension().is_none() {
                    candidate.with_extension("exe")
                } else {
                    candidate
                };
                if executable(&candidate) {
                    return Ok(Self::Direct(candidate));
                }
                #[cfg(windows)]
                if let Some(provider) = ["codex", "claude"].into_iter().find(|p| *p == shell) {
                    if candidate.with_extension("ps1").is_file()
                        || candidate.with_extension("cmd").is_file()
                    {
                        return Ok(Self::Provider(provider));
                    }
                }
            }
        }
        anyhow::bail!("shell is not executable: {shell}")
    }

    pub fn configure(self, ctx: &mut Launch) -> Option<String> {
        match self {
            Self::Direct(executable) => {
                let provider = executable
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_ascii_lowercase();
                #[cfg(unix)]
                {
                    ctx.program = Some(executable.to_string_lossy().into_owned());
                }
                #[cfg(windows)]
                {
                    ctx.shell = Some(executable);
                }
                matches!(provider.as_str(), "codex" | "claude").then_some(provider)
            }
            #[cfg(windows)]
            Self::Provider(provider) => {
                ctx.team_agent = true;
                ctx.program = Some(provider.to_owned());
                Some(provider.to_owned())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_invalid_worker_before_splitting() {
        let exe = std::env::current_exe().unwrap();
        let exe = exe.to_str().unwrap();
        assert!(Worker::new("검토", exe).is_ok());
        assert!(Worker::new(" ", exe).is_err());
        assert!(Worker::new("test", "").is_err());
        assert!(Worker::new("test", &format!("{exe} --arg")).is_err());
        assert!(Worker::new("test", "./not-a-launcher").is_err());
        assert!(Worker::new("test", std::env::temp_dir().to_str().unwrap()).is_err());
    }
}
