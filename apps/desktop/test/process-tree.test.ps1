# SPDX-License-Identifier: GPL-3.0-or-later
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/process-tree.ps1"
# Reproduce a CI runner whose old wininit parent PID was reused by conhost.
$snapshot = @(
    [pscustomobject]@{ IDProcess = 840; CreatingProcessID = 700; ElapsedTime = 10 }
    [pscustomobject]@{ IDProcess = 932; CreatingProcessID = 840; ElapsedTime = 20 }
    [pscustomobject]@{ IDProcess = 3548; CreatingProcessID = 932; ElapsedTime = 30 }
    [pscustomobject]@{ IDProcess = 2892; CreatingProcessID = 3548; ElapsedTime = 40 }
    [pscustomobject]@{ IDProcess = 700; CreatingProcessID = 2892; ElapsedTime = 50 }
    [pscustomobject]@{ IDProcess = 810; CreatingProcessID = 700; ElapsedTime = 50 }
)
$tree = @(Get-FlowmuxProcessTree -RootId 3548 -Snapshot $snapshot)
if (($tree.IDProcess -join ',') -ne '3548,2892,700,810') { throw 'Unexpected benchmark process tree' }
