# Start ALFRED (its windows only, no console) and the Echo bridge (no window), stopping old copies first.
# One math thread each: OpenBLAS/OpenMP/MKL otherwise reserve buffers per core that neither uses
# (ALFRED's voice path is numpy FFT, which does not use them).
param([string]$Echo = "192.168.68.58", [int]$FollowUp = 7)

$root = Split-Path $PSScriptRoot -Parent
$logs = Join-Path $root "logs"
New-Item -ItemType Directory -Force $logs | Out-Null

Get-CimInstance Win32_Process | Where-Object {
    $_.Name -match 'python' -and $_.CommandLine -match '(^|\s)main\.py|echo_bridge\.py' -and
    $_.CommandLine -notmatch 'start_alfred_echo'
} | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
Start-Sleep 2

$env:OPENBLAS_NUM_THREADS = "1"; $env:OMP_NUM_THREADS = "1"; $env:MKL_NUM_THREADS = "1"
$env:CT2_USE_MKL = "0"     # Whisper without MKL's ~720 MB reserve
$env:PYTHONUNBUFFERED = "1"

# pythonw: no console at all (closing it ended ALFRED; its output goes to the log anyway). Not
# -WindowStyle Hidden: Windows applies that to ALFRED's first window too, and the HUD never shows
Start-Process pythonw -ArgumentList "main.py" -WorkingDirectory $root `
    -RedirectStandardOutput "$logs\alfred.out.log" -RedirectStandardError "$logs\alfred.err.log"
Start-Sleep 20      # the bridge connects to ALFRED's dashboard
Start-Process python -ArgumentList "-u tools\echo_bridge.py --echo $Echo --wake alfred --follow-up $FollowUp --cut-in" `
    -WorkingDirectory $root -WindowStyle Hidden `
    -RedirectStandardOutput "$logs\echo_bridge.out.log" -RedirectStandardError "$logs\echo_bridge.err.log"
Write-Host "ALFRED and the Echo bridge started. Logs: $logs"
