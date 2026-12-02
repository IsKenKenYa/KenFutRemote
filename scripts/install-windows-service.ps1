#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Optional elevated Windows unattended host installer for KenFutRemote (kfrd.exe).
    - Installs kfrd.exe into admin-protected Program Files (prevents user-writable SYSTEM hijack)
    - Stores unique 6-digit passcode in SYSTEM/Admin-only ACL file (never in task XML or argv)
    - Preserves existing user TOFU TLS identity when handing off from app-managed daemon
    - Sets unlimited execution time (no 72h cutoff) and opens Private/Domain UDP :52888 firewall rule
#>
param(
    [Parameter(Mandatory = $false)]
    [string]$KfrdExePath = "",
    [Parameter(Mandatory = $false)]
    [string]$BindAddress = "0.0.0.0:52888",
    [Parameter(Mandatory = $false)]
    [string]$Passcode = "",
    [Parameter(Mandatory = $false)]
    [string]$SourceIdentityDir = "",
    [switch]$Uninstall
)

$ErrorActionPreference = "Stop"
$ServiceName = "KenFutRemoteDaemon"
$FirewallRuleName = "KenFutRemote LAN Direct UDP 52888"
$MediaFirewallRuleName = "KenFutRemote Media Stream UDP 52889"
$InstallDir = Join-Path $env:ProgramFiles "KenFutRemote"
$DataDir = Join-Path $env:ProgramData "KenFutRemote"
$IdentityDir = Join-Path $DataDir "identity"
$PasscodeFile = Join-Path $DataDir "passcode.txt"
$InstalledExe = Join-Path $InstallDir "kfrd.exe"

if ($Uninstall) {
    Write-Host "Stopping and removing $ServiceName..."
    Stop-ScheduledTask -TaskName $ServiceName -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskName $ServiceName -Confirm:$false -ErrorAction SilentlyContinue
    Stop-Process -Name "kfrd" -Force -ErrorAction SilentlyContinue
    Remove-NetFirewallRule -DisplayName $FirewallRuleName -ErrorAction SilentlyContinue
    Remove-NetFirewallRule -DisplayName $MediaFirewallRuleName -ErrorAction SilentlyContinue
    if (Test-Path $PasscodeFile) { Remove-Item $PasscodeFile -Force -ErrorAction SilentlyContinue }
    Write-Host "Uninstalled $ServiceName cleanly."
    exit 0
}

if ([string]::IsNullOrWhiteSpace($KfrdExePath)) {
    $baseDir = Split-Path -Parent $PSScriptRoot
    $candidates = @(
        (Join-Path $baseDir "kfrd.exe"),
        (Join-Path $baseDir "apps\windows\bin\x64\Release\net10.0-windows10.0.22621.0\win-x64\kfrd.exe"),
        (Join-Path $baseDir "apps\windows\bin\x64\Debug\net10.0-windows10.0.22621.0\win-x64\kfrd.exe"),
        (Join-Path $baseDir "target\release\kfrd.exe")
    )
    $KfrdExePath = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}

if ([string]::IsNullOrWhiteSpace($KfrdExePath) -or -not (Test-Path $KfrdExePath)) {
    throw "kfrd.exe not found. Pass -KfrdExePath or build Release kfrd first."
}

# Generate a unique CSPRNG 6-digit passcode if none supplied (never use a hardcoded default!)
if ([string]::IsNullOrWhiteSpace($Passcode)) {
    $Passcode = [System.Security.Cryptography.RandomNumberGenerator]::GetInt32(0, 1000000).ToString("D6")
    Write-Host "Generated unique 6-digit unattended passcode: $Passcode"
} elseif ($Passcode -notmatch '^\d{6}$') {
    throw "Passcode must be exactly 6 ASCII digits."
}

# 1. Stop any app-managed user-mode kfrd so UDP :52888 and Named Pipe hand off cleanly
Stop-ScheduledTask -TaskName $ServiceName -ErrorAction SilentlyContinue
Stop-Process -Name "kfrd" -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 400

# 2. Copy kfrd.exe into admin-protected Program Files directory
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
Copy-Item -Path $KfrdExePath -Destination $InstalledExe -Force

# 3. Sync existing user TOFU TLS identity into ProgramData so :52888 (kfrd) and :52889 (WinUI) ALWAYS share the exact same SPKI!
New-Item -ItemType Directory -Force -Path $IdentityDir | Out-Null
if (-not [string]::IsNullOrWhiteSpace($SourceIdentityDir)) {
    $srcCert = Join-Path $SourceIdentityDir "lan-direct-cert.pem"
    $srcKey = Join-Path $SourceIdentityDir "lan-direct-key.pem"
    if ((Test-Path $srcCert) -and (Test-Path $srcKey)) {
        Copy-Item $srcCert (Join-Path $IdentityDir "lan-direct-cert.pem") -Force
        Copy-Item $srcKey (Join-Path $IdentityDir "lan-direct-key.pem") -Force
        Write-Host "Synchronized TLS identity from $SourceIdentityDir to $IdentityDir."
    }
}

# 4. Keep parent ProgramData\KenFutRemote and identity\ traversable by Users (folder-only RX, NO inheritance),
#    so newly generated private keys inherit ONLY SYSTEM:F and Administrators:F (AGENTS.md Rule 3).
[System.IO.File]::WriteAllText($PasscodeFile, $Passcode, (New-Object System.Text.UTF8Encoding($false)))
& icacls $DataDir /inheritance:r /grant:r "SYSTEM:(OI)(CI)F" "Administrators:(OI)(CI)F" "Users:(RX)" | Out-Null
& icacls $IdentityDir /inheritance:r /grant:r "SYSTEM:(OI)(CI)F" "Administrators:(OI)(CI)F" "Users:(RX)" | Out-Null
& icacls $PasscodeFile /inheritance:r /grant:r "SYSTEM:F" "Administrators:F" | Out-Null
$privKey = Join-Path $IdentityDir "lan-direct-key.pem"
if (Test-Path $privKey) {
    & icacls $privKey /inheritance:r /grant:r "SYSTEM:F" "Administrators:F" | Out-Null
}
$pubCert = Join-Path $IdentityDir "lan-direct-cert.pem"
if (Test-Path $pubCert) {
    & icacls $pubCert /inheritance:r /grant:r "SYSTEM:F" "Administrators:F" "Users:R" | Out-Null
}

# 5. Open SINGLE unified UDP :52888 port on Private/Domain profiles only
if (-not (Get-NetFirewallRule -DisplayName $FirewallRuleName -ErrorAction SilentlyContinue)) {
    New-NetFirewallRule `
        -DisplayName $FirewallRuleName `
        -Direction Inbound `
        -Protocol UDP `
        -LocalPort 52888 `
        -Profile Private,Domain `
        -Action Allow | Out-Null
    Write-Host "Added Windows Firewall inbound rule for unified UDP :52888 (Private/Domain)."
}

# 6. Register startup SYSTEM task with unlimited execution time (no 72h limit!)
$action = New-ScheduledTaskAction `
    -Execute $InstalledExe `
    -Argument "--lan-direct-bind $BindAddress --lan-direct-passcode-file `"$PasscodeFile`" --lan-direct-identity-dir `"$IdentityDir`" --skip-host-check"
$trigger = New-ScheduledTaskTrigger -AtStartup
$principal = New-ScheduledTaskPrincipal -UserId "SYSTEM" -LogonType ServiceAccount -RunLevel Highest
$settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -RestartCount 3 `
    -RestartInterval (New-TimeSpan -Minutes 1)

Register-ScheduledTask `
    -TaskName $ServiceName `
    -Action $action `
    -Trigger $trigger `
    -Principal $principal `
    -Settings $settings `
    -Force | Out-Null

Start-ScheduledTask -TaskName $ServiceName
Start-Sleep -Milliseconds 800
$running = Get-Process -Name "kfrd" -ErrorAction SilentlyContinue
if (-not $running) {
    throw "Unattended kfrd task started but no kfrd process is running; check Task Scheduler history."
}
Write-Host "KenFutRemote unattended host daemon ($ServiceName) installed at $InstalledExe and running on $BindAddress."
