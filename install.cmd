@echo off
rem SPDX-License-Identifier: GPL-3.0-or-later
setlocal EnableExtensions DisableDelayedExpansion
pushd "%~dp0"
if errorlevel 1 exit /b 1

rem Keep local source builds unsigned even in a release shell.
set "FLOWMUX_WINDOWS_SIGN_THUMBPRINT="
set "WINDOWS_PFX="
set "WINDOWS_PFX_PASSWORD="
for %%I in (ISCC.exe) do set "ISCC=%%~$PATH:I"
for %%D in ("%ProgramFiles(x86)%" "%ProgramFiles%" "%LOCALAPPDATA%\Programs") do (
    if not defined ISCC if exist "%%~D\Inno Setup 6\ISCC.exe" set "ISCC=%%~D\Inno Setup 6\ISCC.exe"
)

for /f %%P in ('tasklist /FI "IMAGENAME eq Flowmux.exe" /NH') do if /I "%%P"=="Flowmux.exe" goto running
set "VERSION="
for /f "delims=" %%V in ('node -p "process.arch === 'x64' ? require('./apps/desktop/package.json').version : ''"') do set "VERSION=%%V"
if not defined VERSION (
    echo Install Node.js 24 x64 and run this script from a Flowmux checkout. 1>&2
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
if not defined ISCC goto direct
"%ISCC%" /Qp "/O%FLOWMUX_PACKAGE_OUT%" packaging\windows\flowmux.iss
if errorlevel 1 goto cleanup

echo Installing Flowmux for the current user...
"%FLOWMUX_PACKAGE_OUT%\flowmux-desktop_%VERSION%_amd64.exe" /SILENT /NORESTART /NOCLOSEAPPLICATIONS
if errorlevel 1 goto cleanup
goto installed

:direct
if not defined LOCALAPPDATA goto cleanup
set "FLOWMUX_INSTALL_DIR=%LOCALAPPDATA%\Programs\Flowmux"
echo Installing directly to "%FLOWMUX_INSTALL_DIR%" without Inno Setup...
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
echo Installed Flowmux %VERSION%. Open Flowmux from the Start menu.
:done
rmdir /s /q "%FLOWMUX_PACKAGE_OUT%"
popd
exit /b 0

:running
echo Quit Flowmux and run install.cmd from a separate Command Prompt. 1>&2
goto failed
:cleanup
rmdir /s /q "%FLOWMUX_PACKAGE_OUT%"
:failed
popd
echo Flowmux installation failed. 1>&2
exit /b 1
