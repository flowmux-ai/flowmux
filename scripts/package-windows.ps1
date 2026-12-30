# SPDX-License-Identifier: GPL-3.0-or-later
$ErrorActionPreference = 'Stop'
$root = Join-Path $env:FLOWMUX_PACKAGE_OUT 'Flowmux-win32-x64'
$compiler = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'
if (!(Test-Path $compiler)) { throw 'Install Inno Setup 6 before packaging' }
if ($env:VERSION -notmatch '^\d+\.\d+\.\d+$') { throw 'Invalid version' }
# Build runners have the Visual C++ runtime. Users may not, so reject binaries that import it.
$binaries = @(Get-ChildItem (Join-Path $root 'resources\app\bin') -Recurse -File | Where-Object { $_.Extension -in '.exe','.dll' })
if (!$binaries) { throw 'Missing packaged binaries' }
foreach ($file in $binaries) {
    $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($file.FullName))
    if ($text -match '(?i)(vcruntime|msvcp)\d+\w*\.dll') { throw "$($file.Name) needs $($Matches[0]), which a clean Windows does not have" }
}
$setup = "$PWD\dist\flowmux-desktop_$($env:VERSION)_amd64.exe"
$installed = "$env:RUNNER_TEMP\Flowmux installation test"
function Sign-FlowmuxFile($file) {
    $sig = Set-AuthenticodeSignature -LiteralPath $file -Certificate $cert -HashAlgorithm SHA256 -TimestampServer http://timestamp.digicert.com
    if ($sig.Status -ne 'Valid' -or (Get-AuthenticodeSignature -LiteralPath $file).SignerCertificate.Thumbprint -ne $cert.Thumbprint) {
        throw "Signature verification failed for $file"
    }
}
if ($env:WINDOWS_PFX) {
    $cert = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new(
        [Convert]::FromBase64String($env:WINDOWS_PFX), $env:WINDOWS_PFX_PASSWORD)
    Remove-Item Env:WINDOWS_PFX,Env:WINDOWS_PFX_PASSWORD
    foreach ($file in 'Flowmux.exe','resources\app\bin\flowmux-desktop-host.exe','resources\app\bin\flowmux-desktop-cookies.exe','resources\app\bin\cli\flowmux.exe','resources\app\bin\cli\flowmuxctl.exe') {
        Sign-FlowmuxFile (Join-Path $root $file)
    }
}
& $compiler /Qp packaging\windows\flowmux.iss
if ($LASTEXITCODE -ne 0) { throw 'Installer build failed' }
if ($cert) { Sign-FlowmuxFile $setup }
# Use a disposable runner only. Never close a running app to install an update.
if ($env:GITHUB_ACTIONS -ne 'true' -or (Test-Path $installed)) { return }
function Invoke-FlowmuxSetup($binary, $extra) {
    $p = Start-Process -WindowStyle Hidden -Wait -PassThru -FilePath $binary -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOCLOSEAPPLICATIONS $extra"
    if ($p.ExitCode -ne 0) { throw "Installation step failed with exit code $($p.ExitCode)" }
}
foreach ($attempt in 1,2) {
    Invoke-FlowmuxSetup $setup ('/DIR="' + $installed + '"')
    if (!(Test-Path "$installed\Flowmux.exe")) { throw 'Missing installed executable' }
    if ((& "$installed\resources\app\bin\cli\flowmux.exe" --version) -ne "flowmux $env:VERSION") { throw 'Installed CLI mismatch' }
}
# The in-app updater starts setup with these arguments just before Flowmux quits.
# Setup must wait for the app, replace its files and open it again.
function Get-InstalledProcess { Get-Process | Where-Object { $_.Path -like "$installed\*" -and $_.Name -notlike 'unins*' } }
$env:FLOWMUX_DESKTOP_PROFILE = "$env:RUNNER_TEMP\flowmux-update-profile"
Start-Process -FilePath "$installed\Flowmux.exe"
for ($i = 0; $i -lt 60 -and !(Get-InstalledProcess); $i++) { Start-Sleep -Milliseconds 500 }
if (!(Get-InstalledProcess)) { throw 'Flowmux did not start' }
$marker = "$installed\resources\app\NOTICE"
Remove-Item $marker
$update = Start-Process -PassThru -FilePath $setup -ArgumentList ('/SILENT /NORESTART /NOCLOSEAPPLICATIONS /UPDATE=1 "/DIR=' + $installed + '"')
$null = $update.Handle
Start-Sleep -Seconds 10
if ($update.HasExited -or (Test-Path $marker)) { throw 'Setup did not wait for Flowmux to quit' }
Get-InstalledProcess | Stop-Process -Force
if (!$update.WaitForExit(240000)) { $update.Kill(); throw 'The update did not finish' }
if ($update.ExitCode -ne 0) { throw "The update failed with exit code $($update.ExitCode)" }
if (!(Test-Path $marker)) { throw 'The update did not replace the files' }
for ($i = 0; $i -lt 60 -and !(Get-InstalledProcess); $i++) { Start-Sleep -Milliseconds 500 }
if (!(Get-InstalledProcess)) { throw 'The update did not reopen Flowmux' }
Write-Host 'Updated Flowmux after it quit and opened it again'
Start-Sleep -Seconds 5
Get-InstalledProcess | Stop-Process -Force
Start-Sleep -Seconds 2
Invoke-FlowmuxSetup "$installed\unins000.exe" ''
if (Test-Path "$installed\Flowmux.exe") { throw 'Uninstall failed' }
