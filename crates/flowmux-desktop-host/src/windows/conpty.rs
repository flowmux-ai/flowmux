// SPDX-License-Identifier: GPL-3.0-or-later
//! Older Windows consoles send some Unicode as Alt+numpad key-up records.
//! Windows PowerShell's .NET Framework KeyAvailable drops these when PSReadLine
//! polls. Keep the native input stream and use Microsoft's paired console host
//! for powershell.exe only. pwsh, SSH and other programs keep the system API.
use super::*;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{FreeLibrary, HANDLE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

type Create = unsafe extern "system" fn(COORD, HANDLE, HANDLE, u32, *mut HPCON) -> i32;
type Resize = unsafe extern "system" fn(HPCON, COORD) -> i32;
type Close = unsafe extern "system" fn(HPCON);
type Release = unsafe extern "system" fn(HPCON) -> i32;

pub(super) struct Api {
    pub create: Create,
    pub resize: Resize,
    pub close: Close,
    pub release: Option<Release>,
}

static SYSTEM: Api = Api {
    create: CreatePseudoConsole,
    resize: ResizePseudoConsole,
    close: ClosePseudoConsole,
    release: None,
};

pub(super) fn for_shell(shell: &Path) -> Result<&'static Api> {
    static BUNDLED: OnceLock<Result<Api, String>> = OnceLock::new();
    if !shell
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("powershell.exe"))
    {
        return Ok(&SYSTEM);
    }
    let Some(path) = std::env::var_os("FLOWMUX_DESKTOP_CONPTY") else {
        // A standalone host need not have the desktop's Windows assets.
        return Ok(&SYSTEM);
    };
    BUNDLED
        .get_or_init(|| load(Path::new(&path)).map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|e| anyhow!("Cannot start Windows PowerShell with bundled ConPTY: {e}"))
}

fn load(dir: &Path) -> Result<Api> {
    ensure!(dir.is_absolute(), "Expected an absolute ConPTY directory");
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        _ => anyhow::bail!("Unsupported Windows architecture"),
    };
    let spec: serde_json::Value = serde_json::from_str(include_str!("../../conpty.json"))?;
    for name in ["conpty.dll", "OpenConsole.exe"] {
        let mut file = File::open(dir.join(name))?;
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash)?;
        ensure!(
            spec[arch][name] == format!("{:x}", hash.finalize()),
            "Mismatched {name}, rebuild the desktop"
        );
    }
    let path = wide(dir.join("conpty.dll"));
    // SAFETY: both images match the pinned package. Never search the terminal
    // working directory or PATH. The DLL stays loaded for the host lifetime.
    unsafe {
        let module = LoadLibraryExW(
            path.as_ptr(),
            null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if module.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        // These signatures correspond to the package's inc/conpty.h. Resolve
        // the entire interface before exposing any handle to the caller.
        let (Some(create), Some(resize), Some(close), Some(release)) = (
            GetProcAddress(module, c"ConptyCreatePseudoConsole".as_ptr().cast()),
            GetProcAddress(module, c"ConptyResizePseudoConsole".as_ptr().cast()),
            GetProcAddress(module, c"ConptyClosePseudoConsole".as_ptr().cast()),
            GetProcAddress(module, c"ConptyReleasePseudoConsole".as_ptr().cast()),
        ) else {
            FreeLibrary(module);
            anyhow::bail!("Incomplete ConPTY API");
        };
        type Proc = unsafe extern "system" fn() -> isize;
        Ok(Api {
            create: std::mem::transmute::<Proc, Create>(create),
            resize: std::mem::transmute::<Proc, Resize>(resize),
            close: std::mem::transmute::<Proc, Close>(close),
            release: Some(std::mem::transmute::<Proc, Release>(release)),
        })
    }
}
