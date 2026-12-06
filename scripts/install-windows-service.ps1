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
    [string]$KfrCliExePath = "",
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

if ($BindAddress -ne "0.0.0.0:52888") {
    throw "System service requires the unified UDP bind address 0.0.0.0:52888."
}
if ([string]::IsNullOrWhiteSpace($KfrCliExePath)) {
    $baseDir = Split-Path -Parent $PSScriptRoot
    $candidates = @(
        (Join-Path (Split-Path -Parent (Resolve-Path $KfrdExePath).Path) "kfr-cli.exe"),
        (Join-Path $baseDir "target\release\kfr-cli.exe"),
        (Join-Path $baseDir "target\debug\kfr-cli.exe")
    )
    $KfrCliExePath = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if ([string]::IsNullOrWhiteSpace($KfrCliExePath) -or -not (Test-Path $KfrCliExePath)) {
    throw "kfr-cli.exe not found; build kfr-cli with the unified probe command or pass -KfrCliExePath."
}
$KfrCliExePath = (Resolve-Path $KfrCliExePath).Path

# Read one length-prefixed JSON-RPC response from the system service's named pipe.
function Get-UnifiedHostStatus {
    $pipe = [System.IO.Pipes.NamedPipeClientStream]::new(".", "kfr-daemon", [System.IO.Pipes.PipeDirection]::InOut, [System.IO.Pipes.PipeOptions]::Asynchronous)
    $cancel = [System.Threading.CancellationTokenSource]::new(3000)
    try {
        $pipe.Connect(1000)
        $request = [System.Text.Encoding]::UTF8.GetBytes('{"op":"status"}')
        $length = [BitConverter]::GetBytes([System.Net.IPAddress]::HostToNetworkOrder([int]$request.Length))
        [void]$pipe.WriteAsync($length, 0, $length.Length, $cancel.Token).GetAwaiter().GetResult()
        [void]$pipe.WriteAsync($request, 0, $request.Length, $cancel.Token).GetAwaiter().GetResult()
        $pipe.Flush()
        $header = New-Object byte[] 4
        $offset = 0
        while ($offset -lt 4) {
            $n = $pipe.ReadAsync($header, $offset, 4 - $offset, $cancel.Token).GetAwaiter().GetResult()
            if ($n -eq 0) { throw "Unexpected EOF in service IPC header." }
            $offset += $n
        }
        $size = [System.Net.IPAddress]::NetworkToHostOrder([BitConverter]::ToInt32($header, 0))
        if ($size -le 0 -or $size -gt 65536) { throw "Invalid service IPC response size." }
        $payload = New-Object byte[] $size
        $offset = 0
        while ($offset -lt $size) {
            $n = $pipe.ReadAsync($payload, $offset, $size - $offset, $cancel.Token).GetAwaiter().GetResult()
            if ($n -eq 0) { throw "Unexpected EOF in service IPC response." }
            $offset += $n
        }
        $reply = [System.Text.Encoding]::UTF8.GetString($payload) | ConvertFrom-Json
        if (-not $reply.ok -or -not $reply.status) { throw "Service IPC status request failed." }
        return $reply.status
    } finally {
        $pipe.Dispose()
        $cancel.Dispose()
    }
}

# Generate a unique CSPRNG 6-digit passcode if none supplied (never use a hardcoded default!)
if ([string]::IsNullOrWhiteSpace($Passcode)) {
    $Passcode = [System.Security.Cryptography.RandomNumberGenerator]::GetInt32(0, 1000000).ToString("D6")
    Write-Host "Generated unique 6-digit unattended passcode."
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

# 3. Sync existing user TOFU TLS identity into ProgramData so the user-mode app and the SYSTEM
#    task always present the exact same SPKI on the single UDP :52888 listener.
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
$addedFirewallRule = $false
if (-not (Get-NetFirewallRule -DisplayName $FirewallRuleName -ErrorAction SilentlyContinue)) {
    $addedFirewallRule = $true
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
    -Argument "--service-mode --lan-direct-bind $BindAddress --lan-direct-passcode-file `"$PasscodeFile`" --lan-direct-identity-dir `"$IdentityDir`" --skip-host-check"
$trigger = New-ScheduledTaskTrigger -AtStartup
$principal = New-ScheduledTaskPrincipal -UserId "SYSTEM" -LogonType ServiceAccount -RunLevel Highest
$settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -RestartCount 3 `
    -RestartInterval (New-TimeSpan -Minutes 1)

try {
    Register-ScheduledTask `
        -TaskName $ServiceName `
        -Action $action `
        -Trigger $trigger `
        -Principal $principal `
        -Settings $settings `
        -Force | Out-Null

    Start-ScheduledTask -TaskName $ServiceName
    $status = $null
    $lastError = "No IPC response"
    for ($attempt = 0; $attempt -lt 10; $attempt++) {
        try {
            $status = Get-UnifiedHostStatus
            break
        } catch {
            $lastError = $_.Exception.Message
            Start-Sleep -Milliseconds 400
        }
    }
    if (-not $status) { throw "Unified host IPC unavailable: $lastError" }
    $owner = Get-Process -Id $status.pid -ErrorAction Stop
    if ($owner.Path -ne $InstalledExe -or $status.bind_addr -ne $BindAddress) {
        throw "IPC status does not belong to the installed system service."
    }
    if ($status.port_owned_by_desktop) {
        throw "port_owned_by_desktop: UDP :52888 is already occupied; close the desktop host before installation."
    }
    if (-not $status.unified_host_ready -or $status.spki_sha256_hex -notmatch '^[0-9a-fA-F]{64}$') {
        throw "Unified authentication/media listener not ready."
    }
    $probeOutput = & $KfrCliExePath probe --endpoint "127.0.0.1:52888" --expect-spki $status.spki_sha256_hex --json
    if ($LASTEXITCODE -ne 0) { throw "Unified probe failed: $probeOutput" }
    $probe = $probeOutput | ConvertFrom-Json
    if (-not $probe.success -or -not $probe.data.online -or -not $probe.data.spki_match -or -not $probe.data.auth_tls_verified -or -not $probe.data.media_tls_verified) {
        throw "media handshake not verified: authentication and media ALPN TLS verification are both required."
    }
    if ($status.no_capture_source -eq $true) {
        Write-Host "Service host is listening on $BindAddress in headless Session 0 control/relay mode; interactive desktop capture attaches automatically when a user session is active."
    }
    if (-not $probe.data.media_session_verified) {
        Write-Warning "media session/E2EE handshake not verified; authentication and media ALPN TLS verified."
    }
    Write-Host "KenFutRemote unattended host daemon ($ServiceName) installed at $InstalledExe and verified on $BindAddress."
} catch {
    Write-Warning "Service installation failed: $($_.Exception.Message)"
    Stop-ScheduledTask -TaskName $ServiceName -ErrorAction Continue
    Unregister-ScheduledTask -TaskName $ServiceName -Confirm:$false -ErrorAction Continue
    if ($addedFirewallRule) { Remove-NetFirewallRule -DisplayName $FirewallRuleName -ErrorAction Continue }
    if (Test-Path $PasscodeFile) { Remove-Item $PasscodeFile -Force -ErrorAction Continue }
    exit 1
}
