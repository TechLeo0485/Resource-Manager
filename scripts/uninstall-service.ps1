<#
.SYNOPSIS
    Stops and removes the CrashLens service. Run it yourself, as
    administrator.
.DESCRIPTION
    Removes the service registration and "%ProgramFiles%\CrashLens".
    The collected data in %ProgramData%\CrashLens (diagnostic evidence)
    is kept unless you pass -RemoveData.
.PARAMETER RemoveData
    Also delete %ProgramData%\CrashLens (database, logs, saved settings).
#>
[CmdletBinding(SupportsShouldProcess = $true, ConfirmImpact = 'High')]
param(
    [switch]$RemoveData
)

$ErrorActionPreference = 'Stop'
$name = 'CrashLens'
$installDir = Join-Path $env:ProgramFiles 'CrashLens'
$dataDir = Join-Path $env:ProgramData 'CrashLens'

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this script from an elevated (administrator) PowerShell.'
}

$service = Get-Service -Name $name -ErrorAction SilentlyContinue
if ($service) {
    if ($service.Status -ne 'Stopped' -and $PSCmdlet.ShouldProcess($name, 'Stop the service')) {
        Stop-Service -Name $name
    }
    if ($PSCmdlet.ShouldProcess($name, 'Remove the service registration')) {
        & sc.exe delete $name | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'sc.exe delete failed' }
    }
} else {
    Write-Host "No service named '$name' is registered."
}

if ((Test-Path $installDir) -and $PSCmdlet.ShouldProcess($installDir, 'Delete program files')) {
    Remove-Item -LiteralPath $installDir -Recurse -Force
}

if ($RemoveData) {
    if ((Test-Path $dataDir) -and $PSCmdlet.ShouldProcess($dataDir, 'Delete ALL collected CrashLens data')) {
        Remove-Item -LiteralPath $dataDir -Recurse -Force
    }
} elseif (Test-Path $dataDir) {
    Write-Host "Collected data kept in $dataDir (use -RemoveData to delete it)."
}
