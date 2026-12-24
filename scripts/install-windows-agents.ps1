# SPDX-License-Identifier: GPL-3.0-or-later
# Check that new terminals can run the claude, codex and agy commands. Offer to
# install a missing CLI with its official installer, or to add an installed one
# to the user PATH. Flowmux works without them, so a failure here is only a warning.
# Keep this file ASCII and compatible with Windows PowerShell 5.1.
param(
    [switch]$Check,
    [switch]$Yes,
    # The tests replace these registry keys.
    [string]$UserKey = 'HKCU:\Environment',
    [string]$MachineKey = 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue' # The progress bar slows downloads in 5.1.
[Net.ServicePointManager]::SecurityProtocol =
    [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$npm = "$env:APPDATA\npm"
$agents = @(
    @{ Command = 'claude'; Name = 'Claude Code'; Url = 'https://claude.ai/install.ps1'
       Folders = "$env:USERPROFILE\.local\bin", $npm }
    @{ Command = 'codex'; Name = 'Codex CLI'; Url = 'https://chatgpt.com/codex/install.ps1'
       Folders = "$env:LOCALAPPDATA\Programs\OpenAI\Codex\bin", $npm }
    @{ Command = 'agy'; Name = 'Antigravity CLI'; Url = 'https://antigravity.google/cli/install.ps1'
       Folders = @("$env:LOCALAPPDATA\agy\bin") }
)

function Find-Command($name, $folders) {
    foreach ($folder in $folders) {
        foreach ($extension in '.com', '.exe', '.bat', '.cmd') {
            $file = $folder.TrimEnd('\') + "\$name$extension"
            if ([IO.File]::Exists($file)) { return $file }
        }
    }
}

# Read the registered PATH. The PATH of this process can be outdated, and
# install.cmd adds private tools to it that new terminals do not have.
function Get-RegisteredFolders {
    foreach ($key in $MachineKey, $UserKey) {
        "$((Get-Item $key).GetValue('Path', ''))" -split ';' | ForEach-Object { $_.Trim(' "') } | Where-Object { $_ }
    }
}

function Add-UserPath($folder) {
    $key = Get-Item $UserKey
    # Keep unexpanded variables and the value type of the existing PATH.
    $path = "$($key.GetValue('Path', '', 'DoNotExpandEnvironmentNames'))".TrimEnd(';')
    $kind = if ($path) { $key.GetValueKind('Path') } else { 'ExpandString' }
    $path = if ($path) { "$path;$folder" } else { $folder }
    Set-ItemProperty $UserKey -Name Path -Value $path -Type $kind
    # Removing an unused variable tells running programs that the environment changed.
    [Environment]::SetEnvironmentVariable('FLOWMUX_PATH_REFRESH', $null, 'User')
    Write-Host "Added $folder to your user PATH."
}

function Confirm-Step($question) {
    if ($Yes) { return $true }
    # Without a console this reads an empty answer, which means no.
    return (Read-Host "$question [y/N]") -match '^\s*(y|yes)\s*$'
}

function Install-Agent($agent) {
    $script = Join-Path ([IO.Path]::GetTempPath()) "flowmux-$($agent.Command)-$PID.ps1"
    $request = @{ Uri = $agent.Url; OutFile = $script; UseBasicParsing = $true }
    if ($env:HTTPS_PROXY) { $request.Proxy = $env:HTTPS_PROXY }
    $path = $env:PATH
    try {
        Invoke-WebRequest @request
        $env:CODEX_NON_INTERACTIVE = '1' # Otherwise its installer offers to start Codex.
        # The GNU tar of Git Bash cannot open C: paths, so prefer the Windows one.
        $env:PATH = "$env:SystemRoot\System32;$path"
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "The $($agent.Name) installer failed with exit code $LASTEXITCODE" }
    } finally {
        $env:PATH = $path
        Remove-Item Env:CODEX_NON_INTERACTIVE, $script -ErrorAction Ignore
    }
}

$changed = $false
Write-Host 'AI agent commands:'
foreach ($agent in $agents) {
    $command = $agent.Command
    try {
        $file = Find-Command $command (Get-RegisteredFolders)
        if ($file) { Write-Host "  $command is ready ($file)"; continue }

        $file = Find-Command $command $agent.Folders
        if ($file) {
            $folder = Split-Path $file
            Write-Host "  $command is installed in $folder, which is not on PATH"
            if ($Check -or !(Confirm-Step "Add $folder to your user PATH?")) { continue }
        } else {
            Write-Host "  $command is not installed"
            if ($Check -or !(Confirm-Step "Install $($agent.Name) from $($agent.Url) and add it to your user PATH?")) { continue }
            Install-Agent $agent
        }
        # Some installers do not register their folder.
        if (!(Find-Command $command (Get-RegisteredFolders))) {
            $file = Find-Command $command $agent.Folders
            if (!$file) { throw "$command is still unavailable after installation" }
            Add-UserPath (Split-Path $file)
        }
        $changed = $true
        Write-Host "  $command is ready"
    } catch {
        Write-Host "warning: could not set up ${command}: $($_.Exception.Message)"
    }
}
if ($changed) { Write-Host 'Open a new terminal to use the new commands. If Flowmux is running, fully quit and reopen it.' }
exit 0
