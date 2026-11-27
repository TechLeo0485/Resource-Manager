<#
.SYNOPSIS
    Builds CrashLens locally.
.PARAMETER Release
    Build with the release profile.
.PARAMETER NoUi
    Skip the Qt dashboard (no Qt installation needed).
.PARAMETER Test
    Run the core test suite after building.
#>
[CmdletBinding()]
param(
    [switch]$Release,
    [switch]$NoUi,
    [switch]$Test
)

$ErrorActionPreference = 'Stop'
Set-Location (Split-Path -Parent $PSScriptRoot)

$profileArgs = @()
if ($Release) { $profileArgs = @('--release') }

& cargo build @profileArgs --workspace --exclude crashlens-ui
if ($LASTEXITCODE -ne 0) { throw 'core build failed' }

if ($Test) {
    & cargo test --workspace --exclude crashlens-ui
    if ($LASTEXITCODE -ne 0) { throw 'tests failed' }
}

if (-not $NoUi) {
    if (-not $env:QMAKE) {
        $candidate = if ($env:QTDIR) { Join-Path $env:QTDIR 'bin\qmake.exe' } else { 'C:\Qt\6.8.3\msvc2022_64\bin\qmake.exe' }
        if (-not (Test-Path $candidate)) { throw "qmake not found. Set QMAKE to your Qt 6 qmake.exe." }
        $env:QMAKE = $candidate
    }
    Write-Host "Using QMAKE=$env:QMAKE"
    & cargo build @profileArgs -p crashlens-ui
    if ($LASTEXITCODE -ne 0) { throw 'UI build failed' }
}
