# SPDX-License-Identifier: GPL-3.0-or-later
# Invoked only by provider-local.cjs --memory on its own isolated Codex process.
param(
    [Parameter(Mandatory=$true)][int]$RootId,
    [Parameter(Mandatory=$true)][string]$Stage
)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/process-tree.ps1"
$rows = foreach ($sample in 1..3) {
    Start-Sleep -Milliseconds 300
    $all = Get-CimInstance Win32_PerfRawData_PerfProc_Process | Select-Object IDProcess,CreatingProcessID,ElapsedTime,Name,WorkingSetPrivate,PrivateBytes
    $tree = @(Get-FlowmuxProcessTree -RootId $RootId -Snapshot $all)
    # npm's codex.cmd starts a cmd -> node -> codex tree. Include the
    # wrapper costs, but still require a running native Codex process.
    if (!($tree | Where-Object { ($_.Name -split '#')[0] -eq 'codex' })) {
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
