# SPDX-License-Identifier: GPL-3.0-or-later
# Check that install.cmd reports missing tools and installs nothing without consent.
$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) "flowmux-install-$PID"
New-Item -ItemType Directory $root | Out-Null
$env:LOCALAPPDATA = $env:USERPROFILE = $root
$env:PATH = "$env:SystemRoot\System32;$env:SystemRoot\System32\WindowsPowerShell\v1.0"
Remove-Item Env:CARGO_HOME, Env:RUSTUP_TOOLCHAIN -ErrorAction Ignore
Set-Location (Split-Path $PSScriptRoot)
function Invoke-Install($arguments, $status, $expected) {
    $output = (cmd.exe /d /c ".\install.cmd $arguments 2>&1 <nul") -join "`n"
    if ($LASTEXITCODE -ne $status) { throw "install.cmd $arguments exited with ${LASTEXITCODE}: $output" }
    foreach ($text in $expected) {
        if (!$output.Contains($text)) { throw "install.cmd $arguments did not print '$text': $output" }
    }
}
try {
    Invoke-Install '--check' 1 'Rust 1.', 'Node.js 24 x64', 'Git (private copy'
    Invoke-Install '' 1 'Rerun install.cmd with --yes', 'Flowmux installation failed.'
    Invoke-Install '--unknown' 2 'Usage: install.cmd'
    if (Test-Path "$root\flowmux-build") { throw 'install.cmd changed the tool folder without consent' }
} finally {
    Remove-Item $root -Recurse -Force -ErrorAction Ignore
}
