# SPDX-License-Identifier: MIT
# Machine facts for the summary: CPU, RAM, GPU, display, OS, WebView2 runtime.
$ErrorActionPreference = 'SilentlyContinue'
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$gpu = Get-CimInstance Win32_VideoController | Select-Object -First 1
$os = Get-CimInstance Win32_OperatingSystem
$wv = Get-ChildItem 'C:\Program Files (x86)\Microsoft\EdgeWebView\Application' -Directory | Where-Object { $_.Name -match '^\d' } | Sort-Object Name | Select-Object -Last 1
$wvBytes = if ($wv) { (Get-ChildItem $wv.FullName -Recurse -File | Measure-Object Length -Sum).Sum } else { $null }
[pscustomobject]@{
  cpu = $cpu.Name.Trim(); cores = $cpu.NumberOfCores; threads = $cpu.NumberOfLogicalProcessors
  ramGB = [math]::Round($os.TotalVisibleMemorySize / 1MB, 1); freeRamGB = [math]::Round($os.FreePhysicalMemory / 1MB, 1)
  gpu = $gpu.Name; gpuDriver = $gpu.DriverVersion; refreshHz = $gpu.CurrentRefreshRate
  screen = "$($gpu.CurrentHorizontalResolution)x$($gpu.CurrentVerticalResolution)"
  os = "$($os.Caption) $($os.Version)"
  webview2Version = $wv.Name; webview2Bytes = $wvBytes
} | ConvertTo-Json -Compress
