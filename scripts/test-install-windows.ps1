# SPDX-License-Identifier: GPL-3.0-or-later
# Check that install.cmd reports missing tools and installs nothing without consent.
# The agent checks use temporary registry keys and stand-in installers.
$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) "flowmux-install-$PID"
New-Item -ItemType Directory $root | Out-Null
$env:LOCALAPPDATA = $env:APPDATA = $env:USERPROFILE = $root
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

$keys = "HKCU:\Software\flowmux-install-$PID"
$fake = @{ Answers = @(); Questions = @(); Downloads = @() }
# The agent script calls these functions instead of the cmdlets.
function Read-Host($prompt) {
    $fake.Questions += $prompt
    $answer, $fake.Answers = $fake.Answers
    return "$answer"
}
function Invoke-WebRequest($Uri, $OutFile, $Proxy, [switch]$UseBasicParsing) {
    $fake.Downloads += $Uri
    $file = switch ($Uri) {
        'https://claude.ai/install.ps1' { "$root\.local\bin\claude.exe" }
        'https://antigravity.google/cli/install.ps1' { "$root\agy\bin\agy.exe" }
        default { Set-Content $OutFile 'exit 7'; return }
    }
    Set-Content $OutFile "New-Item -ItemType File -Force '$file' | Out-Null"
}
function Invoke-Agents($options, $answers, $questionCount, $expected) {
    $fake.Answers = $answers
    $fake.Questions = @()
    $output = (& "$PSScriptRoot\install-windows-agents.ps1" @options -UserKey "$keys\User" -MachineKey "$keys\Machine" 6>&1) -join "`n"
    if ($LASTEXITCODE -ne 0) { throw "The agent check exited with ${LASTEXITCODE}: $output" }
    if ($fake.Questions.Count -ne $questionCount) { throw "Expected $questionCount questions: $($fake.Questions)" }
    foreach ($text in $expected) {
        if (!$output.Contains($text)) { throw "The agent check did not print '$text': $output" }
    }
}
function Assert-UserPath($expected) {
    $key = Get-Item "$keys\User"
    $path = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    if ($path -ne $expected -or $key.GetValueKind('Path') -ne 'ExpandString') { throw "Unexpected user PATH: $path" }
}
function Test-Agents {
    $original = '%SystemRoot%\flowmux-test;'
    New-Item "$keys\User", "$keys\Machine" -Force | Out-Null
    Set-ItemProperty "$keys\User" Path $original -Type ExpandString

    Invoke-Agents @{ Check = $true } @() 0 'claude is not installed', 'codex is not installed', 'agy is not installed'
    Invoke-Agents @{} @('', 'n', 'x') 3 @()
    if ($fake.Downloads) { throw "Downloaded without consent: $($fake.Downloads)" }
    Assert-UserPath $original

    # An installed CLI only needs PATH. A failed installer must not stop the next one.
    New-Item -ItemType File -Force "$root\.local\bin\claude.exe" | Out-Null
    Invoke-Agents @{} @('y', 'y', 'YES') 3 'claude is installed in', 'could not set up codex: The Codex CLI installer failed with exit code 7', 'agy is ready'
    if ("$($fake.Downloads)" -ne 'https://chatgpt.com/codex/install.ps1 https://antigravity.google/cli/install.ps1') {
        throw "Unexpected downloads: $($fake.Downloads)"
    }
    Assert-UserPath "%SystemRoot%\flowmux-test;$root\.local\bin;$root\agy\bin"

    # Registered commands need no question. An npm shim in the machine PATH counts too.
    New-Item -ItemType File -Force "$root\machine\codex.cmd" | Out-Null
    Set-ItemProperty "$keys\Machine" Path "`"$root\machine\`"" -Type ExpandString
    Invoke-Agents @{} @() 0 'claude is ready', 'codex is ready', 'agy is ready'

    # A missing user PATH is created, and -Yes asks nothing.
    Remove-Item "$root\.local" -Recurse
    Remove-ItemProperty "$keys\User" Path
    Invoke-Agents @{ Yes = $true } @() 0 'claude is ready', 'Open a new terminal'
    Assert-UserPath "$root\.local\bin;$root\agy\bin"
}
try {
    Test-Agents
    Invoke-Install '--check' 1 'Rust 1.', 'Node.js 24 x64', 'Git (private copy', 'AI agent commands:'
    Invoke-Install '' 1 'Rerun install.cmd with --yes', 'Flowmux installation failed.'
    Invoke-Install '--unknown' 2 'Usage: install.cmd'
    if (Test-Path "$root\flowmux-build") { throw 'install.cmd changed the tool folder without consent' }
} finally {
    Remove-Item $keys -Recurse -Force -ErrorAction Ignore
    Remove-Item $root -Recurse -Force -ErrorAction Ignore
}
