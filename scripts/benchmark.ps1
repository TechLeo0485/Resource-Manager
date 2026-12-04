<#
.SYNOPSIS
    Measures the running CrashLens service's own overhead (read-only).
.DESCRIPTION
    Samples the crashlens-service process with Windows performance
    counters (CPU %, working set, private bytes, I/O) once per -IntervalSeconds
    for -Minutes, plus the database file sizes, and writes a Markdown
    summary to benchmarks\service-<date>.md. It changes nothing: no
    settings, no stress, no service control. Use a release build.
.PARAMETER Minutes
    Measurement length (default 30).
.PARAMETER IntervalSeconds
    Sample spacing (default 5).
#>
[CmdletBinding()]
param(
    [ValidateRange(1, 1440)][int]$Minutes = 30,
    [ValidateRange(1, 60)][int]$IntervalSeconds = 5
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$proc = Get-Process -Name 'crashlens-service' -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $proc) { throw 'crashlens-service is not running.' }

$cores = [Environment]::ProcessorCount
$counters = @(
    '\Process(crashlens-service)\% Processor Time',
    '\Process(crashlens-service)\Working Set',
    '\Process(crashlens-service)\Private Bytes',
    '\Process(crashlens-service)\IO Write Bytes/sec',
    '\Process(crashlens-service)\IO Read Bytes/sec'
)
$samples = [int]($Minutes * 60 / $IntervalSeconds)
Write-Host "Sampling $samples times every $IntervalSeconds s ($Minutes min)..."
$data = Get-Counter -Counter $counters -SampleInterval $IntervalSeconds -MaxSamples $samples

function Stat([string]$suffix, [double]$scale) {
    $v = foreach ($s in $data) {
        ($s.CounterSamples | Where-Object { $_.Path -like "*$suffix" }).CookedValue / $scale
    }
    $m = $v | Measure-Object -Average -Maximum
    $sorted = $v | Sort-Object
    $p95 = $sorted[[Math]::Min($sorted.Count - 1, [int][Math]::Ceiling($sorted.Count * 0.95) - 1)]
    [pscustomobject]@{ Avg = $m.Average; P95 = $p95; Max = $m.Maximum }
}

$cpu = Stat '% processor time' $cores           # share of all cores
$ws = Stat 'working set' 1MB
$priv = Stat 'private bytes' 1MB
$wr = Stat 'io write bytes/sec' 1KB
$rd = Stat 'io read bytes/sec' 1KB

$dataDir = if ($env:CRASHLENS_DATA_DIR) { $env:CRASHLENS_DATA_DIR } else { Join-Path $env:ProgramData 'CrashLens' }
$dbBytes = (Get-ChildItem -Path $dataDir -Filter 'crashlens.db*' -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum
$version = (& (Join-Path $root 'target\release\crashlens.exe') --version 2>$null)

$out = Join-Path $root ("benchmarks\service-{0:yyyy-MM-dd-HHmm}.md" -f (Get-Date))
New-Item -ItemType Directory -Force (Split-Path $out) | Out-Null
$f = '{0:N3}'
@"
# Service overhead measurement

- Date (local): $(Get-Date -Format 'yyyy-MM-dd HH:mm')
- Build: $version
- Duration: $Minutes min, sample every $IntervalSeconds s ($samples samples)
- Logical processors: $cores

| Metric | Average | P95 | Max |
|---|---|---|---|
| CPU (% of all cores) | $($f -f $cpu.Avg) | $($f -f $cpu.P95) | $($f -f $cpu.Max) |
| Working set (MB) | $($f -f $ws.Avg) | $($f -f $ws.P95) | $($f -f $ws.Max) |
| Private bytes (MB) | $($f -f $priv.Avg) | $($f -f $priv.P95) | $($f -f $priv.Max) |
| Disk write (KB/s) | $($f -f $wr.Avg) | $($f -f $wr.P95) | $($f -f $wr.Max) |
| Disk read (KB/s) | $($f -f $rd.Avg) | $($f -f $rd.P95) | $($f -f $rd.Max) |

Database files at the end: $([Math]::Round($dbBytes / 1MB, 2)) MB
"@ | Out-File -FilePath $out -Encoding utf8
Write-Host "Written to $out"
Get-Content $out
