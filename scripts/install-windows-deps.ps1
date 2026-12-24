# SPDX-License-Identifier: GPL-3.0-or-later
# Check the tools that install.cmd builds with and install the missing ones
# after one confirmation. install.cmd puts the private tool folders and Cargo
# on PATH, and names the pinned toolchain in RUSTUP_TOOLCHAIN.
# Keep this file ASCII and compatible with Windows PowerShell 5.1.
param([switch]$Check, [switch]$Yes)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue' # The progress bar slows downloads in 5.1.
[Net.ServicePointManager]::SecurityProtocol =
    [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$repo = Split-Path $PSScriptRoot
$tools = Join-Path $env:LOCALAPPDATA 'flowmux-build'
$work = Join-Path $tools "pending-$PID"
$nodeMajor = 24
$gitVersion = '2.56.1.2'
$gitTag = 'v2.56.1.windows.2'
$gitHash = 'e9a9cad9be796c049d2bf709aadb728d85615011675b8e0c67548bda66f30d28'
$vcTools = 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64'
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$toolchain = $env:RUSTUP_TOOLCHAIN
# rustup commands below name the toolchain. A missing override would only get in the way.
Remove-Item Env:RUSTUP_TOOLCHAIN -ErrorAction Ignore

function Test-Command($name) { [bool](Get-Command $name -CommandType Application -ErrorAction Ignore) }

# Windows PowerShell turns redirected native stderr into errors, so relax the preference here.
function Read-Tool($file, [string[]]$arguments) {
    $ErrorActionPreference = 'Continue'
    & $file $arguments 2>$null
}

function Test-BuildTools {
    # A developer prompt can supply tools that the Visual Studio installer does not manage.
    if ($env:LIB -and $env:INCLUDE -and (Test-Command cl.exe) -and (Test-Command link.exe)) { return $true }
    if (!(Test-Path $vswhere)) { return $false }
    if (!(Read-Tool $vswhere @('-latest', '-products', '*', '-requires', $vcTools, '-property', 'installationPath'))) { return $false }
    $kits = (Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots' -ErrorAction Ignore).KitsRoot10
    return [bool]($kits -and (Test-Path "$kits\Lib\*\um\x64\kernel32.lib") -and (Test-Path "$kits\Include\*\um\windows.h"))
}

function Test-Rust {
    if (!(Test-Command cargo.exe)) { return $false }
    if (Test-Command rustup.exe) {
        return [bool](Read-Tool rustup.exe @('toolchain', 'list') | Where-Object { $_.StartsWith($toolchain) })
    }
    if (!(Test-Command rustc.exe)) { return $false }
    $info = (Read-Tool rustc.exe @('-vV')) -join "`n"
    $minimum = [regex]::Match((Get-Content "$repo\Cargo.toml" -Raw), '(?m)^rust-version = "([\d.]+)"').Groups[1].Value
    return $info -match '(?m)^host: x86_64-pc-windows-msvc' -and
        $info -match '(?m)^release: (\d+\.\d+\.\d+)' -and [version]$Matches[1] -ge [version]$minimum
}

function Test-Node {
    if (!(Test-Command node.exe) -or !(Test-Command npm.cmd)) { return $false }
    $info = Read-Tool node.exe @('-p', "process.arch + ' ' + process.versions.node")
    return "$info" -match '^x64 (\d+)\.' -and [int]$Matches[1] -ge $nodeMajor
}

function Test-Git { Test-Command git.exe }

function Save-File($url, $name, $sha256) {
    $file = Join-Path $work $name
    $request = @{ Uri = $url; OutFile = $file; UseBasicParsing = $true }
    if ($env:HTTPS_PROXY) { $request.Proxy = $env:HTTPS_PROXY }
    for ($attempt = 1; ; $attempt++) {
        try { Invoke-WebRequest @request; break }
        catch {
            if ($attempt -eq 3) { throw "Could not download $url ($($_.Exception.Message))" }
            Start-Sleep -Seconds $attempt
        }
    }
    if ($sha256 -and (Get-FileHash $file -Algorithm SHA256).Hash -ne $sha256) { throw "SHA-256 mismatch for $url" }
    return $file
}

# Replace a private tool folder. Virus scanners can briefly lock new files, so retry the rename.
function Move-Tool($source, $target) {
    if (Test-Path $target) { Remove-Item $target -Recurse -Force }
    for ($attempt = 1; ; $attempt++) {
        try { [IO.Directory]::Move($source, $target); return }
        catch {
            if ($attempt -eq 6) { throw }
            Start-Sleep -Seconds $attempt
        }
    }
}

function Expand-Zip($file, $target) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::ExtractToDirectory($file, $target)
}

function Install-BuildTools {
    $setup = Save-File 'https://aka.ms/vs/17/release/vs_buildtools.exe' 'vs_buildtools.exe'
    $signature = Get-AuthenticodeSignature $setup
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') {
        throw 'The Visual Studio Build Tools download has no valid Microsoft signature'
    }
    $arguments = '--passive --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools ' +
        "--add $vcTools --add Microsoft.VisualStudio.Component.Windows11SDK.26100"
    if (Test-Path $vswhere) {
        $existing = Read-Tool $vswhere @('-latest', '-products', 'Microsoft.VisualStudio.Product.BuildTools',
            '-version', '[17.0,18.0)', '-property', 'installationPath')
        if ($existing) { $arguments = "modify --installPath `"$existing`" $arguments" }
    }
    Write-Host 'Approve the administrator prompt. The Visual Studio installer shows its own progress.'
    $process = Start-Process -FilePath $setup -ArgumentList $arguments -Verb RunAs -Wait -PassThru
    if ($process.ExitCode -eq 3010) { Write-Host 'Visual Studio Build Tools asks for a restart. Restart Windows if the build fails.' }
    elseif ($process.ExitCode -ne 0) {
        throw "The Visual Studio installer failed with exit code $($process.ExitCode). See the dd_*.log files in $env:TEMP"
    }
}

function Install-Rust {
    if (Test-Command rustup.exe) {
        & rustup.exe toolchain install $toolchain --profile minimal --no-self-update
    } else {
        $url = 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe'
        $sum = Save-File "$url.sha256" 'rustup-init.exe.sha256'
        $setup = Save-File $url 'rustup-init.exe' (Get-Content $sum -Raw).Substring(0, 64)
        & $setup -y --profile minimal --default-toolchain $toolchain
    }
    if ($LASTEXITCODE -ne 0) { throw "rustup failed with exit code $LASTEXITCODE" }
}

function Install-Node {
    $base = "https://nodejs.org/dist/latest-v$nodeMajor.x"
    $sums = Get-Content (Save-File "$base/SHASUMS256.txt" 'SHASUMS256.txt') -Raw
    $entry = [regex]::Match($sums, '(?m)^([0-9a-f]{64})  (node-v[\d.]+-win-x64)\.zip')
    if (!$entry.Success) { throw "No Node.js $nodeMajor release for Windows x64" }
    $name = $entry.Groups[2].Value
    Expand-Zip (Save-File "$base/$name.zip" 'node.zip' $entry.Groups[1].Value) $work
    Move-Tool (Join-Path $work $name) (Join-Path $tools 'node')
}

function Install-Git {
    $url = "https://github.com/git-for-windows/git/releases/download/$gitTag/MinGit-$gitVersion-64-bit.zip"
    $target = Join-Path $work 'git'
    Expand-Zip (Save-File $url 'git.zip' $gitHash) $target
    Move-Tool $target (Join-Path $tools 'git')
}

# Build Tools come first because rustup looks for them.
$needs = @(
    @{ Name = 'Visual Studio Build Tools'; Test = 'Test-BuildTools'; Install = 'Install-BuildTools'
       Detail = 'C++ tools and Windows SDK, several GB, needs administrator approval' }
    @{ Name = "Rust $toolchain"; Test = 'Test-Rust'; Install = 'Install-Rust'
       Detail = 'installed with rustup for your account' }
    @{ Name = "Node.js $nodeMajor x64"; Test = 'Test-Node'; Install = 'Install-Node'
       Detail = "private copy in $tools" }
    @{ Name = 'Git'; Test = 'Test-Git'; Install = 'Install-Git'
       Detail = "private copy in $tools" }
)

try {
    $missing = @($needs | Where-Object { !(& $_.Test) })
    if (!$missing) {
        if ($Check) { Write-Host 'Prerequisites OK' }
        exit 0
    }
    Write-Host 'Flowmux needs these missing tools to build:'
    foreach ($need in $missing) { Write-Host "  $($need.Name) ($($need.Detail))" }
    if ($Check) { exit 1 }
    if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64' -and $env:PROCESSOR_ARCHITEW6432 -ne 'AMD64') {
        throw 'Automatic installation supports Windows x64 only'
    }
    if ($missing.Test -contains 'Test-BuildTools') {
        Write-Host 'Continuing accepts the Build Tools license: https://visualstudio.microsoft.com/license-terms/'
    }
    if (!$Yes) {
        if ([Console]::IsInputRedirected) { throw 'Installing tools needs confirmation. Rerun install.cmd with --yes' }
        if ((Read-Host 'Install them now? [Y/n]') -notmatch '^\s*(y|yes)?\s*$') { throw 'Installation cancelled' }
    }
    New-Item -ItemType Directory -Force $work | Out-Null
    foreach ($need in $missing) {
        Write-Host "Installing $($need.Name)..."
        & $need.Install
        if (!(& $need.Test)) { throw "$($need.Name) is still unavailable after installation" }
    }
} catch {
    [Console]::Error.WriteLine("error: $($_.Exception.Message)")
    exit 1
} finally {
    if (Test-Path $work) { Remove-Item $work -Recurse -Force -ErrorAction Ignore }
}
