# Stop engine + sidecar from this portable pack
Get-Process tg-engine -ErrorAction SilentlyContinue | ForEach-Object {
  Stop-Process -Id $_.Id -Force
  Write-Host "stopped engine $($_.Id)"
}
Get-CimInstance Win32_Process -ErrorAction SilentlyContinue |
  Where-Object { $_.CommandLine -match 'sidecar\.py' } |
  ForEach-Object {
    Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue
    Write-Host "stopped sidecar $($_.ProcessId)"
  }
Start-Sleep -Seconds 1
Write-Host "Done. Dashboard should be offline."
