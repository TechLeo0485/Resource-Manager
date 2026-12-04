<#
.SYNOPSIS
    Installs the CrashLens monitoring service. Run it yourself, as
    administrator, only when you decide to; CrashLens never installs
    itself.
.DESCRIPTION
    1. Copies crashlens-service.exe to "%ProgramFiles%\CrashLens".
    2. Creates %ProgramData%\CrashLens (database, logs, saved settings):
       SYSTEM and Administrators full control, interactive users read.
    3. Registers the "CrashLens" service (LocalSystem, automatic start,
       restart on failure) and, unless -NoStart, starts it.
    The script shows every step and asks before changing anything unless
    -Confirm:$false is given. Nothing else on the system is changed.
.PARAMETER Binary
    Path to crashlens-service.exe (default: target\release\crashlens-service.exe).
.PARAMETER NoStart
    Register the service without starting it.
#>
[CmdletBinding(SupportsShouldProcess = $true, ConfirmImpact = 'High')]
param(
    [string]$Binary = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\release\crashlens-service.exe'),
    [switch]$NoStart
)

$ErrorActionPreference = 'Stop'
$name = 'CrashLens'
$installDir = Join-Path $env:ProgramFiles 'CrashLens'
$dataDir = Join-Path $env:ProgramData 'CrashLens'
$target = Join-Path $installDir 'crashlens-service.exe'

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this script from an elevated (administrator) PowerShell.'
}
if (-not (Test-Path $Binary)) { throw "Service binary not found: $Binary (build it first: scripts\build.ps1 -Release -NoUi)" }
if (Get-Service -Name $name -ErrorAction SilentlyContinue) {
    throw "A service named '$name' already exists. Run scripts\uninstall-service.ps1 first."
}

Write-Host "Install directory: $installDir"
Write-Host "Data directory:    $dataDir"

# Check the binary before installing it.
& $Binary --check --data-dir $dataDir
if ($LASTEXITCODE -ne 0) { throw 'crashlens-service --check failed; nothing was installed.' }

if ($PSCmdlet.ShouldProcess($installDir, 'Copy crashlens-service.exe')) {
    New-Item -ItemType Directory -Force $installDir | Out-Null
    Copy-Item -LiteralPath $Binary -Destination $target -Force
}

if ($PSCmdlet.ShouldProcess($dataDir, 'Set the data directory ACL (SYSTEM/Administrators full, interactive users read)')) {
    New-Item -ItemType Directory -Force $dataDir | Out-Null
    # (OI)(CI) = files and subfolders; inheritance from ProgramData removed.
    # Interactive users (S-1-5-4) may read, so the dashboard and CLI can
    # open the database read-only; only the service writes.
    & icacls $dataDir /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' '*S-1-5-4:(OI)(CI)RX' | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'icacls failed' }
}

if ($PSCmdlet.ShouldProcess($name, 'Register the Windows service (LocalSystem, automatic start)')) {
    New-Service -Name $name -BinaryPathName "`"$target`" --service" -DisplayName 'CrashLens stability monitor' `
        -Description 'Records system health and Windows events locally to explain crashes and freezes. No network access.' `
        -StartupType Automatic | Out-Null
    # Restart after 60 s on the first two failures; reset the count daily.
    & sc.exe failure $name reset= 86400 actions= restart/60000/restart/60000// | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'sc.exe failure failed' }
}

if (-not $NoStart -and $PSCmdlet.ShouldProcess($name, 'Start the service')) {
    Start-Service -Name $name
    Get-Service -Name $name | Format-Table -AutoSize Name, Status, StartType
}
Write-Host 'Done. Check it with: crashlens status'
