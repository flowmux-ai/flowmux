# SPDX-License-Identifier: GPL-3.0-or-later
param([switch]$Mixed, [switch]$Soak, [switch]$DisableGpu, [switch]$BackgroundOutput)
if ([int]$Mixed.IsPresent + [int]$Soak.IsPresent + [int]$BackgroundOutput.IsPresent -gt 1) { throw 'Select one benchmark at a time' }
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
node -e "require(process.argv[1])" "$root\node_modules\electron"
if ($LASTEXITCODE -ne 0) { throw 'Cannot install Electron' }
$folder = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) "flowmux-$(New-Guid)")).FullName
Write-Output "Measurement folder $folder"
$oldCwd = $env:FLOWMUX_DESKTOP_CWD
$previous = $env:FLOWMUX_DESKTOP_PROFILE
$oldFeature = $env:FLOWMUX_TEST_FEATURES
$oldMixed = $env:FLOWMUX_MIXED_BENCH
$oldLayout = $env:FLOWMUX_BENCH_LAYOUT
$oldSoak = $env:FLOWMUX_BENCH_SOAK
$shellName = if ($env:FLOWMUX_DESKTOP_SHELL) {
    [IO.Path]::GetFileNameWithoutExtension($env:FLOWMUX_DESKTOP_SHELL)
} else {
    $resolved = node -e "console.log(require(process.argv[1]).windowsShell(process.env,process.cwd()))" "$root\shell.cjs"
    if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve default shell' }
    [IO.Path]::GetFileNameWithoutExtension($resolved)
}
if ($shellName -notin 'powershell', 'pwsh') { throw 'Benchmark requires PowerShell' }
Write-Output "Expected shell $shellName"
$mode = '--memory-test'
$lastStage = 'full12'
if ($Mixed) {
    $mode = '--integration-test'
    $lastStage = 'browser'
}
try {
    if ($BackgroundOutput) {
        $env:FLOWMUX_BENCH_LAYOUT = 'background'
        $lastStage = 'searched'
    }
    $env:FLOWMUX_DESKTOP_PROFILE = $folder
    if ($Soak) {
        $env:FLOWMUX_BENCH_SOAK = '1'
        $env:FLOWMUX_BENCH_LAYOUT = 'windows'
        $lastStage = 'settled'
    }
    if ($Mixed) {
        $env:FLOWMUX_DESKTOP_CWD = node "$PSScriptRoot/review-fixture.cjs" $folder
        if ($LASTEXITCODE -ne 0) { throw 'Cannot create review fixture' }
        $env:FLOWMUX_TEST_FEATURES = '1'
        $env:FLOWMUX_MIXED_BENCH = '1'
    }
    $launchArgs = @('.', $mode)
    if ($DisableGpu) { $launchArgs += @('--disable-gpu', '--disable-webgl') }
    $p = Start-Process -WindowStyle Hidden -FilePath "$root\node_modules\electron\dist\electron.exe" -ArgumentList $launchArgs -PassThru -WorkingDirectory $root -RedirectStandardOutput "$folder\out.txt" -RedirectStandardError "$folder\err.txt"
} finally {
    $env:FLOWMUX_BENCH_LAYOUT = $oldLayout
    $env:FLOWMUX_BENCH_SOAK = $oldSoak
    $env:FLOWMUX_DESKTOP_CWD = $oldCwd
    $env:FLOWMUX_DESKTOP_PROFILE = $previous
    $env:FLOWMUX_TEST_FEATURES = $oldFeature
    $env:FLOWMUX_MIXED_BENCH = $oldMixed
}
$watch = [Diagnostics.Stopwatch]::StartNew()
$timeout = if ($Soak) { 420 } else { 180 }
while (!$p.HasExited -and $watch.Elapsed.TotalSeconds -lt $timeout) {
    foreach ($f in (Get-ChildItem $folder -File -Filter '*.stage')) {
        $tag = $f.BaseName
        if (Test-Path "$folder\$tag.ok") { continue }
        $meta = Get-Content -Raw $f.FullName | ConvertFrom-Json
        if ($meta.pid -ne $p.Id) { throw 'Unexpected root process' }
        $samples = foreach ($sample in 1..3) {
            $all = Get-CimInstance Win32_PerfRawData_PerfProc_Process | Select-Object IDProcess,CreatingProcessID,Name,WorkingSetPrivate,PrivateBytes
            $ids = @([int]$p.Id)
            do {
                $more = @($all | Where-Object {($_.CreatingProcessID -in $ids) -and ($_.IDProcess -notin $ids)} | ForEach-Object {[int]$_.IDProcess})
                $ids += $more
            } while ($more.Count)
            $rows = @($all | Where-Object {$_.IDProcess -in $ids})
            $shells = @($rows | Where-Object { $_.IDProcess -in $meta.shells -and ($_.Name -split '#')[0] -eq $shellName })
            if ($shells.Count -ne $meta.tabs) { throw "$tag expected $($meta.tabs) PowerShell PTYs, observed $($shells.Count)" }
            $rows | Select-Object @{n='stage';e={$tag}},@{n='sample';e={$sample}},@{n='role';e={$meta.roles.([string]$_.IDProcess)}},* | Export-Csv "$folder\raw.csv" -Append
            [math]::Round(($rows | Measure-Object WorkingSetPrivate -Sum).Sum / 1MB, 1)
            Start-Sleep -Milliseconds 300
        }
        Write-Output "$tag $(@($samples | Sort-Object)[1]) MiB private working set"
        New-Item -ItemType File "$folder\$tag.ok" | Out-Null
    }
    Start-Sleep -Milliseconds 120
}
Get-Content "$folder\err.txt" -Tail 5
if (!$p.HasExited -or $p.ExitCode -ne 0 -or !(Test-Path "$folder\$lastStage.ok")) { throw 'Benchmark incomplete' }
