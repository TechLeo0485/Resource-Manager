<#
.SYNOPSIS
    Read-only check of the CrashLens development environment.
.DESCRIPTION
    Reports which build prerequisites are present. It installs nothing,
    changes nothing, and does not print hardware identifiers.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Continue'
$missing = @()

function Write-Check([string]$Name, [bool]$Ok, [string]$Detail) {
    $mark = if ($Ok) { '[ok]     ' } else { '[missing]' }
    Write-Host ("{0} {1,-26} {2}" -f $mark, $Name, $Detail)
}

# Rust
$rustc = Get-Command rustc -ErrorAction SilentlyContinue
if ($rustc) { Write-Check 'Rust (rustc)' $true (& rustc --version) }
else { Write-Check 'Rust (rustc)' $false 'Install rustup from https://rustup.rs (stable, x86_64-pc-windows-msvc)'; $missing += 'rust' }

# MSVC
$vsRoots = @("${env:ProgramFiles(x86)}\Microsoft Visual Studio", "$env:ProgramFiles\Microsoft Visual Studio")
$msvc = $null
foreach ($root in $vsRoots) {
    if (Test-Path $root) {
        $msvc = Get-ChildItem $root -Directory -ErrorAction SilentlyContinue |
            ForEach-Object { Get-ChildItem $_.FullName -Directory -ErrorAction SilentlyContinue } |
            ForEach-Object { Join-Path $_.FullName 'VC\Tools\MSVC' } |
            Where-Object { Test-Path $_ } |
            ForEach-Object { Get-ChildItem $_ -Directory } |
            Sort-Object Name -Descending | Select-Object -First 1
        if ($msvc) { break }
    }
}
if ($msvc) { Write-Check 'MSVC toolset' $true $msvc.Name }
else { Write-Check 'MSVC toolset' $false 'Install Visual Studio 2022 Build Tools with "Desktop development with C++"'; $missing += 'msvc' }

# Windows SDK
$sdkInclude = "${env:ProgramFiles(x86)}\Windows Kits\10\Include"
if (Test-Path $sdkInclude) { Write-Check 'Windows SDK' $true ((Get-ChildItem $sdkInclude -Name) -join ', ') }
else { Write-Check 'Windows SDK' $false 'Install the Windows 11 SDK'; $missing += 'sdk' }

# Qt
$qmake = $env:QMAKE
if (-not $qmake -and $env:QTDIR) { $qmake = Join-Path $env:QTDIR 'bin\qmake.exe' }
if (-not $qmake) { $qmake = 'C:\Qt\6.8.3\msvc2022_64\bin\qmake.exe' }
if (Test-Path $qmake) {
    $qtVersion = & $qmake -query QT_VERSION
    Write-Check 'Qt (qmake)' $true "$qtVersion at $qmake"
    $qmlDir = & $qmake -query QT_INSTALL_QML
    Write-Check 'Qt Quick Controls' (Test-Path (Join-Path $qmlDir 'QtQuick\Controls')) ''
} else { Write-Check 'Qt (qmake)' $false 'Install Qt 6.8 for MSVC 2022 64-bit and set QMAKE'; $missing += 'qt' }

# Debugger (optional, for crash dump analysis in Phase 13)
$cdb = "${env:ProgramFiles(x86)}\Windows Kits\10\Debuggers\x64\cdb.exe"
Write-Check 'cdb.exe (optional)' (Test-Path $cdb) 'Windows SDK "Debugging Tools for Windows" feature'

Write-Host ''
if ($missing.Count -eq 0) { Write-Host 'All required tools found.' }
else { Write-Host ("Missing: {0}. Nothing was installed." -f ($missing -join ', ')) }
