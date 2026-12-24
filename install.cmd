@echo off
rem SPDX-License-Identifier: GPL-3.0-or-later
rem Usage: install.cmd [--check] [--yes]
rem --check lists missing build tools and agent commands. --yes installs them without asking.
setlocal EnableExtensions DisableDelayedExpansion
set "DEPS_CHECK="
set "DEPS_YES="
:options
if "%~1"=="" goto start
if /i "%~1"=="--check" (
    set "DEPS_CHECK=-Check"
) else if /i "%~1"=="--yes" (
    set "DEPS_YES=-Yes"
) else if /i "%~1"=="-y" (
    set "DEPS_YES=-Yes"
) else (
    echo Usage: install.cmd [--check] [--yes] 1>&2
    exit /b 2
)
shift /1
goto options

:start
pushd "%~dp0"
if errorlevel 1 exit /b 1

rem Keep local source builds unsigned even in a release shell.
set "FLOWMUX_WINDOWS_SIGN_THUMBPRINT="
set "WINDOWS_PFX="
set "WINDOWS_PFX_PASSWORD="
if not defined NODE_USE_ENV_PROXY set "NODE_USE_ENV_PROXY=1"
for %%I in (ISCC.exe) do set "ISCC=%%~$PATH:I"
for %%D in ("%ProgramFiles(x86)%" "%ProgramFiles%" "%LOCALAPPDATA%\Programs") do (
    if not defined ISCC if exist "%%~D\Inno Setup 6\ISCC.exe" set "ISCC=%%~D\Inno Setup 6\ISCC.exe"
)

rem Private Node.js and Cargo precede older copies. The private Git is only a fallback.
set "CARGO_BIN=%USERPROFILE%\.cargo\bin"
if defined CARGO_HOME set "CARGO_BIN=%CARGO_HOME%\bin"
set "PATH=%LOCALAPPDATA%\flowmux-build\node;%CARGO_BIN%;%PATH%;%LOCALAPPDATA%\flowmux-build\git\cmd"
rem Name the MSVC toolchain so that a different rustup default host cannot replace it.
if not defined RUSTUP_TOOLCHAIN for /f "tokens=2 delims== " %%V in ('findstr /b "channel" rust-toolchain.toml') do set "RUSTUP_TOOLCHAIN=%%~V-x86_64-pc-windows-msvc"
rem PowerShell 7 module paths break Windows PowerShell. It restores its own default.
set "PSModulePath="
if not exist ".git" (
    echo Flowmux builds from a Git checkout, not a source ZIP. Clone https://github.com/flowmux-ai/flowmux.git first. 1>&2
    goto failed
)
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\install-windows-deps.ps1 %DEPS_CHECK% %DEPS_YES%
set "DEPS_STATUS=%errorlevel%"
if not "%DEPS_STATUS%"=="0" if not defined DEPS_CHECK goto failed
rem Agent commands are optional and never stop the installation. Ask before the long build.
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\install-windows-agents.ps1 %DEPS_CHECK% %DEPS_YES%
if defined DEPS_CHECK (
    popd
    exit /b %DEPS_STATUS%
)

set "VERSION="
for /f "delims=" %%V in ('node -p "process.arch === 'x64' ? require('./apps/desktop/package.json').version : ''"') do set "VERSION=%%V"
if not defined VERSION (
    echo Could not read the version from apps\desktop\package.json. 1>&2
    goto failed
)
if not defined CARGO_TARGET_DIR set "CARGO_TARGET_DIR=target"
for %%I in ("%CARGO_TARGET_DIR%") do set "CARGO_TARGET_DIR=%%~fI"

echo Building Flowmux %VERSION% for Windows x64...
cargo build --release --locked -p flowmux-desktop-host
if errorlevel 1 goto failed
call npm.cmd ci --prefix apps\desktop
if errorlevel 1 goto failed

rem The packager requires a fresh destination on every run.
set "FLOWMUX_PACKAGE_OUT=%TEMP%\flowmux-install-%RANDOM%-%RANDOM%"
mkdir "%FLOWMUX_PACKAGE_OUT%"
if errorlevel 1 goto failed
call npm.cmd run package --prefix apps\desktop
if errorlevel 1 goto cleanup
if not exist "%FLOWMUX_PACKAGE_OUT%\Flowmux-win32-x64\Flowmux.exe" (
    echo Missing the Windows x64 desktop package. 1>&2
    goto cleanup
)
if not defined LOCALAPPDATA goto cleanup
set "FLOWMUX_INSTALL_DIR=%LOCALAPPDATA%\Programs\Flowmux"
call :available
if errorlevel 1 goto alternate
if not defined ISCC goto direct
"%ISCC%" /Qp "/O%FLOWMUX_PACKAGE_OUT%" packaging\windows\flowmux.iss
if errorlevel 1 goto cleanup

echo Installing Flowmux for the current user...
"%FLOWMUX_PACKAGE_OUT%\flowmux-desktop_%VERSION%_amd64.exe" /SILENT /NORESTART /NOCLOSEAPPLICATIONS /DIR="%FLOWMUX_INSTALL_DIR%"
if errorlevel 1 goto cleanup
goto installed

:alternate
echo The current installation is in use. Leaving it running.
set "FLOWMUX_INSTALL_DIR=%LOCALAPPDATA%\Programs\Flowmux-Next"
call :available
if errorlevel 1 (
    echo Neither Flowmux installation folder is writable. Both copies were left intact. 1>&2
    goto cleanup
)
:direct
echo Installing directly to "%FLOWMUX_INSTALL_DIR%"...
xcopy "%FLOWMUX_PACKAGE_OUT%\Flowmux-win32-x64\*" "%FLOWMUX_INSTALL_DIR%" /E /I /H /Q /Y
if errorlevel 1 goto cleanup
if not exist "%FLOWMUX_INSTALL_DIR%\Flowmux.exe" goto cleanup
powershell.exe -NoProfile -NonInteractive -Command ^
    "$ErrorActionPreference = 'Stop';" ^
    "$menu = [Environment]::GetFolderPath('Programs');" ^
    "$link = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $menu 'Flowmux.lnk'));" ^
    "$link.TargetPath = Join-Path $env:FLOWMUX_INSTALL_DIR 'Flowmux.exe';" ^
    "$link.WorkingDirectory = [Environment]::GetFolderPath('MyDocuments'); $link.Save()"
if errorlevel 1 (
    echo Start menu shortcut unavailable. Launch "%FLOWMUX_INSTALL_DIR%\Flowmux.exe" directly. 1>&2
    goto done
)
:installed
echo Installed Flowmux %VERSION%. To switch builds, fully quit Flowmux and reopen it from the Start menu.
:done
rmdir /s /q "%FLOWMUX_PACKAGE_OUT%"
popd
exit /b 0

:available
rem Probe the actual binaries without writing. Unrelated flowmux.exe processes may be CLI clients.
if not exist "%FLOWMUX_INSTALL_DIR%\" exit /b 0
node -e "const fs = require('node:fs'); process.chdir(process.env.FLOWMUX_INSTALL_DIR); for (const file of fs.globSync(['*.exe', '*.dll', 'resources/app/bin/**/*.{exe,dll}'])) fs.closeSync(fs.openSync(file, 'r+'))" 2>nul
exit /b %errorlevel%

:cleanup
rmdir /s /q "%FLOWMUX_PACKAGE_OUT%"
:failed
popd
echo Flowmux installation failed. 1>&2
exit /b 1
