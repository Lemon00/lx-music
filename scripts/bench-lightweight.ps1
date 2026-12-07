param(
    [string]$Binary = "target\release-fast\lx-music.exe",
    [ValidateRange(0, 2147483647)]
    [int]$ProcessId = 0,
    [ValidateRange(2, 86400)]
    [int]$Seconds = 20,
    [ValidateSet('idle', 'paused', 'playing', 'tray')]
    [string]$Scenario = 'idle',
    [string[]]$ExtraArgs = @()
)

$ErrorActionPreference = "Stop"

if ($env:Path -notlike "*D:\msys64\ucrt64\bin*" -and (Test-Path "D:\msys64\ucrt64\bin")) {
    $env:Path = "D:\msys64\ucrt64\bin;" + $env:Path
}

$ownedProcess = $ProcessId -eq 0
if ($ownedProcess) {
    $resolvedBinary = (Resolve-Path -LiteralPath $Binary).Path
    $portable = Join-Path (Split-Path -Parent $resolvedBinary) 'portable'
    if (-not (Test-Path -LiteralPath $portable -PathType Container) -or
        @(Get-ChildItem -LiteralPath $portable -Force).Count -gt 0) {
        throw 'Launch benchmarks require an isolated executable beside an empty portable/ directory. Use -ProcessId to measure an already configured player.'
    }
    $launch = @{ FilePath = $resolvedBinary; PassThru = $true; WindowStyle = 'Hidden' }
    if ($ExtraArgs.Count -gt 0) { $launch.ArgumentList = $ExtraArgs }
    $proc = Start-Process @launch
} else {
    $proc = Get-Process -Id $ProcessId -ErrorAction Stop
}

$samples = New-Object System.Collections.Generic.List[object]
$proc.Refresh()
$previousCpu = $proc.TotalProcessorTime.TotalSeconds
$previousAt = [System.Diagnostics.Stopwatch]::StartNew()
$previousSeconds = 0.0

try {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Seconds 2
        $proc.Refresh()
        if ($proc.HasExited) {
            throw "Process exited early with code $($proc.ExitCode)"
        }
        $elapsedSeconds = $previousAt.Elapsed.TotalSeconds
        $cpuSeconds = $proc.TotalProcessorTime.TotalSeconds
        $cpuPercent = 100 * ($cpuSeconds - $previousCpu) / ($elapsedSeconds - $previousSeconds)
        $samples.Add([pscustomobject]@{
            Time       = (Get-Date).ToString("HH:mm:ss")
            PrivateMB  = [math]::Round($proc.PrivateMemorySize64 / 1MB, 2)
            WorkingMB  = [math]::Round($proc.WorkingSet64 / 1MB, 2)
            CpuSec     = [math]::Round($proc.CPU, 2)
            CpuPercent = [math]::Round($cpuPercent, 2)
            Threads    = $proc.Threads.Count
        })
        $previousCpu = $cpuSeconds
        $previousSeconds = $elapsedSeconds
    }
}
finally {
    if ($ownedProcess -and $proc -and -not $proc.HasExited) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        $proc.WaitForExit(3000) | Out-Null
    }
}

if ($samples.Count -eq 0) {
    Write-Output "No samples collected."
    exit 1
}

$privMeasure = $samples | Measure-Object -Property PrivateMB -Average -Maximum
$wsMeasure = $samples | Measure-Object -Property WorkingMB -Average -Maximum
$thrMeasure = $samples | Measure-Object -Property Threads -Average -Maximum
$cpuMeasure = $samples | Measure-Object -Property CpuPercent -Average -Maximum

Write-Output "Scenario: $Scenario (prepare this state before sampling; CPU 100% = one logical core)."
Write-Output "| Metric | Avg | Max / Final |"
Write-Output "| --- | ---: | ---: |"
Write-Output ("| Private Memory (MB) | {0:N2} | {1:N2} |" -f $privMeasure.Average, $privMeasure.Maximum)
Write-Output ("| Working Set (MB) | {0:N2} | {1:N2} |" -f $wsMeasure.Average, $wsMeasure.Maximum)
Write-Output ("| Threads | {0:N1} | {1:N0} |" -f $thrMeasure.Average, $thrMeasure.Maximum)
Write-Output ("| CPU (%) | {0:N2} | {1:N2} |" -f $cpuMeasure.Average, $cpuMeasure.Maximum)
