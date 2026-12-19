# SPDX-License-Identifier: GPL-3.0-or-later
# Invoked only by provider-local.cjs --memory on its own isolated Codex process.
param(
    [Parameter(Mandatory=$true)][int]$RootId,
    [Parameter(Mandatory=$true)][string]$Stage
)
$ErrorActionPreference = 'Stop'
$rows = foreach ($sample in 1..3) {
    Start-Sleep -Milliseconds 300
    $all = Get-CimInstance Win32_PerfRawData_PerfProc_Process
    $ids = @($RootId)
    do {
        $next = @($all | Where-Object { $_.CreatingProcessID -in $ids -and $_.IDProcess -notin $ids } | ForEach-Object { [int]$_.IDProcess })
        $ids += $next
    } while ($next.Count)
    $tree = @($all | Where-Object { $_.IDProcess -in $ids })
    if (!($tree | Where-Object { $_.IDProcess -eq $RootId -and $_.Name -like 'codex*' })) {
        throw 'The isolated Codex server is no longer running'
    }
    [pscustomobject]@{
        stage = $Stage
        sample = $sample
        processes = $tree.Count
        workingSetMiB = [math]::Round(($tree | Measure-Object WorkingSetPrivate -Sum).Sum / 1MB, 1)
        privateBytesMiB = [math]::Round(($tree | Measure-Object PrivateBytes -Sum).Sum / 1MB, 1)
    }
}
$rows | ConvertTo-Json -Compress
