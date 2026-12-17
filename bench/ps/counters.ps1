# SPDX-License-Identifier: MIT
# Per-process memory and GPU memory for the given PIDs, one sample, JSON on stdout.
# WMI perf classes are used because Get-Counter paths are translated on non-English Windows.
param([Parameter(Mandatory)][string]$Pids)
$ErrorActionPreference = 'Stop'
$want = @{}
foreach ($p in $Pids.Split(',')) { $want[[int]$p] = $true }

$rows = @{}
foreach ($p in Get-CimInstance Win32_PerfFormattedData_PerfProc_Process | Where-Object { $want.ContainsKey([int]$_.IDProcess) }) {
  $rows[[int]$p.IDProcess] = [ordered]@{ pid = [int]$p.IDProcess; name = $p.Name; privateBytes = [int64]$p.PrivateBytes; commitBytes = [int64]$p.PageFileBytes; privateWorkingSet = [int64]$p.WorkingSetPrivate; gpuDedicated = [int64]0; gpuShared = [int64]0; gpuLocal = [int64]0; gpuNonLocal = [int64]0; gpuTotalCommitted = [int64]0 }
}
foreach ($g in Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory) {
  if ($g.Name -match '^pid_(\d+)_' -and $rows.ContainsKey([int]$Matches[1])) {
    $r = $rows[[int]$Matches[1]]
    $r.gpuDedicated += [int64]$g.DedicatedUsage; $r.gpuShared += [int64]$g.SharedUsage; $r.gpuLocal += [int64]$g.LocalUsage
    $r.gpuNonLocal += [int64]$g.NonLocalUsage; $r.gpuTotalCommitted += [int64]$g.TotalCommitted
  }
}
@($rows.Values | ForEach-Object { [pscustomobject]$_ }) | ConvertTo-Json -Compress
