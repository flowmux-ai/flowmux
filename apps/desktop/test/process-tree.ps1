# SPDX-License-Identifier: GPL-3.0-or-later
# Win32_PerfRawData_PerfProc_Process exposes a start timestamp in the raw
# ElapsedTime counter. A process created before the current holder of its
# parent PID belongs to an older tree, even if the PID now matches conhost.
function Get-FlowmuxProcessTree {
    param([int]$RootId, [object[]]$Snapshot)
    $children = @{}
    foreach ($row in $Snapshot) {
        if ($row.IDProcess -eq $RootId) { $rootRow = $row }
        $parent = [int]$row.CreatingProcessID
        $children[$parent] += @($row)
    }
    if (!$rootRow -or !$rootRow.ElapsedTime) { throw 'Missing benchmark root or start time' }
    $pending = [System.Collections.Generic.Queue[object]]::new()
    $seen = [System.Collections.Generic.HashSet[int]]::new()
    $pending.Enqueue($rootRow)
    while ($pending.Count) {
        $row = $pending.Dequeue()
        if (!$seen.Add([int]$row.IDProcess)) { continue }
        $row
        foreach ($child in $children[[int]$row.IDProcess]) {
            if ($child.IDProcess -gt 0 -and $child.ElapsedTime -ge $row.ElapsedTime) {
                $pending.Enqueue($child)
            }
        }
    }
}
