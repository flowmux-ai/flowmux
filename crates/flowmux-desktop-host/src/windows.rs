// SPDX-License-Identifier: GPL-3.0-or-later
//! Single-owner handles. The console is closed while its independent reader
//! is still draining output (important on Windows versions before 24H2).
use super::*;
use std::mem::{size_of, size_of_val};
use std::os::windows::{
    ffi::OsStrExt,
    io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::ptr::{null, null_mut};
use windows_sys::Win32::System::{Console::*, JobObjects::*, Threading::*};

mod conpty;

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
fn hr(code: i32) -> Result<()> {
    anyhow::ensure!(code >= 0, "ConPTY HRESULT {code:#x}");
    Ok(())
}
fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

// The desktop process uses redirected standard handles. Some Windows console
// children would otherwise inherit these instead of using their pseudoconsole.
pub fn transport() -> Result<(File, File)> {
    let read = io::stdin().as_handle().try_clone_to_owned()?;
    let write = io::stdout().as_handle().try_clone_to_owned()?;
    clear_handles()?;
    Ok((read.into(), write.into()))
}
pub fn clear_handles() -> io::Result<()> {
    // SAFETY: called once, before threads or child processes exist. The
    // stdio transport duplicates its own handles before this step.
    unsafe {
        for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            check(SetStdHandle(id, null_mut()))?;
        }
    }
    Ok(())
}

struct Console {
    handle: HPCON,
    api: &'static conpty::Api,
}
impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: this console owns the handle and its matching API.
        unsafe { (self.api.close)(self.handle) }
    }
}
struct Attr(Vec<usize>);
impl Drop for Attr {
    fn drop(&mut self) {
        // SAFETY: constructed only after successful initialization.
        unsafe { DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast()) }
    }
}
pub struct Process {
    // Field order matters: stop all members before releasing the console.
    _job: OwnedHandle,
    console: Console,
    pub shell: Option<String>,
}
fn coord(cols: u16, rows: u16) -> COORD {
    COORD {
        X: cols as i16,
        Y: rows as i16,
    }
}
impl Process {
    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        // SAFETY: self owns this live handle, dimensions are checked in the host.
        hr(unsafe { (self.console.api.resize)(self.console.handle, coord(cols, rows)) })
    }
}

// OpenSSH consumes CRT argv. Escape backslashes before a quote, including the
// closing quote, without interpreting any argument in a PowerShell script.
fn push_arg(command: &mut String, arg: &str) {
    command.push_str(" \"");
    let mut slashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        if c == '"' {
            slashes = slashes * 2 + 1;
        }
        command.extend(std::iter::repeat_n('\\', slashes));
        command.push(c);
        slashes = 0;
    }
    command.extend(std::iter::repeat_n('\\', slashes * 2));
    command.push('"');
}

pub fn spawn(ctx: &Launch) -> Result<Spawned> {
    let (to_console, writer) = io::pipe()?;
    let (reader, from_console) = io::pipe()?;
    let ssh = ctx
        .program
        .as_deref()
        .is_some_and(|p| p.starts_with("ssh:"));
    let system =
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
            .join("System32");
    let shell = if ssh {
        system.join(r"OpenSSH\ssh.exe")
    } else {
        ctx.shell
            .clone()
            .or_else(|| std::env::var_os("FLOWMUX_DESKTOP_SHELL").map(PathBuf::from))
            .unwrap_or_else(|| system.join(r"WindowsPowerShell\v1.0\powershell.exe"))
    };
    anyhow::ensure!(
        shell.is_absolute() && shell.is_file(),
        "Shell executable not found: {}",
        shell.display()
    );
    // A cmd default applies to interactive terminals. Agent launches below
    // use PowerShell syntax and must never pass those arguments through cmd.
    let cmd = !ctx.direct
        && shell
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("cmd.exe"));
    let shell = if cmd && ctx.program.is_some() {
        system.join(r"WindowsPowerShell\v1.0\powershell.exe")
    } else {
        shell
    };
    let command_prompt = cmd && ctx.program.is_none();
    let exe = wide(&shell);
    let api = conpty::for_shell(&shell)?;
    let mut command = format!("\"{}\"", shell.display());
    let powershell = shell
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("powershell") || s.eq_ignore_ascii_case("pwsh"));
    if ssh || ctx.direct {
        for arg in &ctx.args {
            push_arg(&mut command, arg);
        }
    } else if powershell {
        // Keep the user's profile and prompt. The console forwards OSC 9;9 to the renderer.
        // Write it through the host UI. [Console]::Write encodes with the OEM code page
        // and turns Korean and other non-ASCII folder names into '?'.
        // A Team PTY must never fall back to an interactive shell on provider exit.
        if !ctx.team_agent {
            command.push_str(" -NoExit");
        }
        command.push_str(concat!(
            r#" -Command "$global:FlowmuxSavedPrompt=$function:prompt;"#,
            "function global:prompt { $e=[char]27;",
            "$Host.UI.Write((''+$e+']9;9;'+$PWD.ProviderPath+[char]7));",
            "$p=& $global:FlowmuxSavedPrompt;",
            "if (!$env:NO_COLOR -and $p -is [string] -and $p -ceq ('PS '+$PWD+'> ')) {",
            "return (''+$e+'[92mPS '+$e+'[96m'+$PWD+$e+'[93m>'+$e+'[0m ') }; $p };"
        ));
        if let Some(program) = &ctx.program {
            command.push_str(&format!(" & '{program}'"));
            // Fork and resume use only validated provider arguments.
            for arg in &ctx.args {
                ensure!(
                    arg.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c)),
                    "Invalid provider argument"
                );
                command.push_str(&format!(" '{arg}'"));
            }
            if let Some(storage) = &ctx.storage {
                // User paths are values in the child's environment, never script text.
                for pair in storage.arguments.chunks_exact(2) {
                    command.push_str(match pair[0].as_str() {
                        "--config" => " --config $env:CLINE_DIR",
                        "--data-dir" => " --data-dir $env:CLINE_DATA_DIR",
                        _ => anyhow::bail!("Unknown storage flag"),
                    });
                }
            }
        }
        command.push('"');
    } else {
        ensure!(ctx.program.is_none(), "Direct launch requires PowerShell");
    }
    let mut cmd = wide(command);
    let cwd = wide(&ctx.cwd);
    // Windows reads the first value of duplicate environment entries. Never let
    // a noninteractive launcher override the capabilities of the new ConPTY.
    let overrides = ctx.vars();
    let dumb = std::env::var("TERM").is_ok_and(|v| v == "dumb");
    let mut env: Vec<_> = std::env::vars_os()
        .filter(|(k, _)| {
            let name = k.to_string_lossy().to_ascii_uppercase();
            !(name.starts_with("FLOWMUX_")
                || ctx
                    .storage
                    .as_ref()
                    .is_some_and(|s| s.clears(&name) || s.environment.contains_key(&name))
                || (command_prompt && name == "PROMPT")
                || (dumb && name == "NO_COLOR")
                || overrides.iter().any(|(key, _)| *key == name))
        })
        .collect();
    if command_prompt {
        // Report directory changes via the same OSC 9;9 as PowerShell.
        // Use cmd's prompt expansion so paths are never parsed as commands.
        let mut prompt = std::ffi::OsString::from(r"$E]9;9;$P$E\");
        prompt.push(std::env::var_os("PROMPT").unwrap_or_else(|| "$P$G".into()));
        env.push(("PROMPT".into(), prompt));
    }
    env.extend(overrides.into_iter().map(|(k, v)| (k.into(), v.into())));
    if let Some(storage) = &ctx.storage {
        env.extend(
            storage
                .environment
                .iter()
                .map(|(k, v)| (k.into(), v.into())),
        );
    }
    env.sort_by_cached_key(|(k, _)| k.to_string_lossy().to_uppercase());
    let mut block = Vec::new();
    for (mut k, v) in env {
        k.push("=");
        k.push(v);
        block.extend(wide(k))
    }
    block.push(0);
    // SAFETY: pipe handles remain live through console creation. Attribute
    // storage is pointer-aligned and outlives CreateProcessW. All strings and
    // the environment are terminated and owned until the API returns.
    unsafe {
        let mut handle = 0;
        hr((api.create)(
            coord(offline::Size::INITIAL.cols, offline::Size::INITIAL.rows),
            to_console.as_raw_handle(),
            from_console.as_raw_handle(),
            0,
            &mut handle,
        ))?;
        let console = Console { handle, api };
        drop((to_console, from_console));
        let mut bytes = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        anyhow::ensure!(bytes > 0, "Cannot size startup attribute list");
        let mut buf = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let attr = buf.as_mut_ptr().cast();
        check(InitializeProcThreadAttributeList(attr, 1, 0, &mut bytes))?;
        let _guard = Attr(buf);
        check(UpdateProcThreadAttribute(
            attr,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            handle as *const _,
            size_of::<HPCON>(),
            null_mut(),
            null(),
        ))?;
        let mut si = STARTUPINFOEXW::default();
        si.StartupInfo.cb = size_of_val(&si) as u32;
        si.lpAttributeList = attr;
        let raw = CreateJobObjectW(null(), null());
        if raw.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        let job = OwnedHandle::from_raw_handle(raw);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        check(SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        ))?;
        let mut pi = PROCESS_INFORMATION::default();
        check(CreateProcessW(
            exe.as_ptr(),
            cmd.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
            block.as_ptr().cast(),
            cwd.as_ptr(),
            &si.StartupInfo,
            &mut pi,
        ))?;
        let child = OwnedHandle::from_raw_handle(pi.hProcess);
        let main_thread = OwnedHandle::from_raw_handle(pi.hThread);
        if let Err(e) = check(AssignProcessToJobObject(raw, child.as_raw_handle())) {
            TerminateProcess(child.as_raw_handle(), 1);
            return Err(e.into());
        }
        // Once a client is attached the extra console reference is no longer
        // needed. The job guard terminates the suspended child on failure.
        if let Some(release) = api.release {
            hr(release(handle))?;
        }
        if ResumeThread(main_thread.as_raw_handle()) == u32::MAX {
            return Err(io::Error::last_os_error().into());
        }
        let pid = pi.dwProcessId;
        Ok(Spawned {
            process: Process {
                _job: job,
                console,
                shell: if ctx.direct || ctx.program.is_some() {
                    None
                } else {
                    shell
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_ascii_lowercase())
                },
            },
            pid,
            reader: Box::new(reader),
            writer: Box::new(writer),
            wait: Box::new(move || {
                WaitForSingleObject(child.as_raw_handle(), INFINITE);
                let mut code = 0u32;
                let read = GetExitCodeProcess(child.as_raw_handle(), &mut code) != 0;
                Exit {
                    code: read.then_some(code as i32),
                    ..Default::default()
                }
            }),
        })
    }
}

// Query only known interpreter descendants; command lines never cross IPC.
pub fn command_line(pid: u32) -> Vec<String> {
    use windows_sys::Win32::Foundation::{HANDLE, UNICODE_STRING};
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(
            process: HANDLE,
            class: u32,
            buffer: *mut std::ffi::c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
    }
    // SAFETY: handle and aligned output buffer stay owned throughout the query.
    // Class 60 returns an in-buffer UNICODE_STRING, checked before dereferencing.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return vec![];
        }
        let _guard = OwnedHandle::from_raw_handle(process);
        let mut buffer = vec![0usize; 128 * 1024 / size_of::<usize>()];
        let mut returned = 0;
        if NtQueryInformationProcess(
            process,
            60,
            buffer.as_mut_ptr().cast(),
            size_of_val(buffer.as_slice()) as u32,
            &mut returned,
        ) < 0
            || returned as usize > size_of_val(buffer.as_slice())
            || (returned as usize) < size_of::<UNICODE_STRING>()
        {
            return vec![];
        }
        let text = &*buffer.as_ptr().cast::<UNICODE_STRING>();
        let start = text.Buffer as usize;
        let base = buffer.as_ptr() as usize;
        let len = usize::from(text.Length);
        if len == 0
            || len % 2 != 0
            || start % 2 != 0
            || start < base + size_of::<UNICODE_STRING>()
            || start
                .checked_add(len)
                .is_none_or(|end| end > base + returned as usize)
        {
            return vec![];
        }
        let text = std::slice::from_raw_parts(text.Buffer, len / 2);
        split_command_line(text)
    }
}

fn split_command_line(text: &[u16]) -> Vec<String> {
    use windows_sys::Win32::{Foundation::LocalFree, UI::Shell::CommandLineToArgvW};
    if text.is_empty() || text.contains(&0) {
        return vec![];
    }
    let text: Vec<_> = text.iter().copied().chain([0]).collect();
    // SAFETY: input is terminated; Shell owns the argument allocation until
    // LocalFree. Every returned argument is a terminated UTF-16 string.
    unsafe {
        let mut count = 0;
        let args = CommandLineToArgvW(text.as_ptr(), &mut count);
        if args.is_null() {
            return vec![];
        }
        let result = std::slice::from_raw_parts(args, count as usize)
            .iter()
            .map(|&arg| {
                let mut len = 0;
                while *arg.add(len) != 0 {
                    len += 1;
                }
                String::from_utf16_lossy(std::slice::from_raw_parts(arg, len))
            })
            .collect();
        LocalFree(args.cast());
        result
    }
}

#[cfg(test)]
mod command_line_tests {
    use super::*;

    #[test]
    fn shell_parses_quoted_paths_empty_args_and_escaped_quotes() {
        let raw =
            r#""C:\Program Files\node.exe" "C:\agent tools\gemini.js" "" "a\"b" "C:\tools\\""#;
        assert_eq!(
            split_command_line(&raw.encode_utf16().collect::<Vec<_>>()),
            [
                r"C:\Program Files\node.exe",
                r"C:\agent tools\gemini.js",
                "",
                "a\"b",
                "C:\\tools\\"
            ]
        );
        assert!(split_command_line(&[0]).is_empty());
    }

    #[test]
    fn reads_current_process_command_line() {
        let args = command_line(std::process::id());
        assert!(!args.is_empty());
        assert_eq!(PathBuf::from(&args[0]), std::env::current_exe().unwrap());
        assert!(command_line(0).is_empty());
    }
}
