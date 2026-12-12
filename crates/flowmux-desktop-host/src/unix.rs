// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use nix::pty::{openpty, Winsize};
use std::os::unix::{io::AsRawFd, process::CommandExt};
use std::process::Command;

pub fn transport() -> Result<(io::Stdin, io::Stdout)> {
    Ok((io::stdin(), io::stdout()))
}
pub struct Process {
    master: File,
    pid: i32,
}
impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the child is its own session and process group leader.
        unsafe {
            libc::kill(-self.pid, libc::SIGHUP);
        }
    }
}
fn size(cols: u16, rows: u16) -> Winsize {
    Winsize {
        ws_col: cols,
        ws_row: rows,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}
impl Process {
    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        // SAFETY: master is an open PTY and the size lives through ioctl.
        if unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size(cols, rows)) } < 0
        {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }
}
pub fn spawn(ctx: &Launch) -> Result<Spawned> {
    let pair = openpty(Some(&size(100, 30)), None)?;
    let master = File::from(pair.master);
    let slave = File::from(pair.slave);
    for f in [&master, &slave] {
        use nix::fcntl::{fcntl, FcntlArg, FdFlag};
        fcntl(f.as_raw_fd(), FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
    }
    let shell = std::env::var_os("FLOWMUX_DESKTOP_SHELL")
        .or_else(|| std::env::var_os("SHELL"))
        .unwrap_or_else(|| "/bin/sh".into());
    let mut cmd = Command::new(shell);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("FLOWMUX_") {
            cmd.env_remove(k);
        }
    }
    cmd.arg("-l")
        .envs(ctx.vars())
        .current_dir(&ctx.cwd)
        .stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave);
    // SAFETY: only async-signal-safe operations between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let reader = Box::new(master.try_clone()?);
    let writer = Box::new(master.try_clone()?);
    let mut child = cmd.spawn()?;
    let pid = child.id();
    Ok(Spawned {
        reader,
        writer,
        pid,
        process: Process {
            master,
            pid: pid as i32,
        },
        wait: Box::new(move || {
            let _ = child.wait();
        }),
    })
}
