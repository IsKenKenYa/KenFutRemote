#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Unified Windows system setup helper for KenFutRemote.
    Always writes a structured result log to -ResultLogPath so the UI surfaces exact errors/exit codes.
#>
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("SetupFirewall", "CleanupAndFirewall", "PurgeLegacy")]
    [string]$Action,
    [Parameter(Mandatory = $false)]
    [string]$WinUIExe = "",
    [Parameter(Mandatory = $false)]
    [string]$ResultLogPath = ""
)

$ErrorActionPreference = "Stop"
$lines = New-Object System.Collections.Generic.List[string]

function Log([string]$msg) {
    $lines.Add($msg)
    Write-Host $msg
}

function Ensure-UdpRule([string]$Name, [int]$Port) {
    $existing = Get-NetFirewallRule -DisplayName $Name -ErrorAction SilentlyContinue
    if ($existing) {
        Set-NetFirewallRule -DisplayName $Name -Enabled True -Profile Private,Domain -Action Allow | Out-Null
        Log "Updated firewall rule: $Name (UDP $Port, Private/Domain)"
    } else {
        New-NetFirewallRule -DisplayName $Name -Direction Inbound -Protocol UDP -LocalPort $Port -Profile Private,Domain -Action Allow | Out-Null
        Log "Created firewall rule: $Name (UDP $Port, Private/Domain)"
    }
}

try {
    if ($Action -in @("CleanupAndFirewall", "PurgeLegacy")) {
        $procs = Get-Process -Name "kfrd" -ErrorAction SilentlyContinue
        if ($procs) {
            Stop-ScheduledTask -TaskName "KenFutRemoteDaemon" -ErrorAction SilentlyContinue
            $procs | Stop-Process -Force -ErrorAction Stop
            Log "Stopped conflicting kfrd.exe process(es): $(($procs | ForEach-Object Id) -join ', ')"
        }
    }

    if ($Action -eq "PurgeLegacy") {
        Stop-ScheduledTask -TaskName "KenFutRemoteDaemon" -ErrorAction SilentlyContinue
        Unregister-ScheduledTask -TaskName "KenFutRemoteDaemon" -Confirm:$false -ErrorAction SilentlyContinue
        $progData = Join-Path $env:ProgramData "KenFutRemote"
        if (Test-Path $progData) {
            Remove-Item -LiteralPath $progData -Recurse -Force -ErrorAction Stop
            Log "Removed legacy directory: $progData"
        }
    }

    if ($Action -in @("SetupFirewall", "CleanupAndFirewall")) {
        Ensure-UdpRule "KenFutRemote LAN Direct UDP 52888" 52888
        Ensure-UdpRule "KenFutRemote Media Stream UDP 52889" 52889
        if (-not [string]::IsNullOrWhiteSpace($WinUIExe) -and (Test-Path $WinUIExe)) {
            $appRule = "KenFutRemote Client (Private LAN)"
            if (Get-NetFirewallRule -DisplayName $appRule -ErrorAction SilentlyContinue) {
                Set-NetFirewallRule -DisplayName $appRule -Program $WinUIExe -Enabled True -Profile Private,Domain -Action Allow | Out-Null
            } else {
                New-NetFirewallRule -DisplayName $appRule -Direction Inbound -Program $WinUIExe -Profile Private,Domain -Action Allow | Out-Null
            }
            Log "Ensured app firewall rule for $WinUIExe"
        }
    }

    if (-not [string]::IsNullOrWhiteSpace($ResultLogPath)) {
        [System.IO.File]::WriteAllText($ResultLogPath, ($lines -join "`n"), (New-Object System.Text.UTF8Encoding($false)))
    }
    exit 0
} catch {
    $errMsg = $_.Exception.Message
    Log "ERROR: $errMsg"
    if (-not [string]::IsNullOrWhiteSpace($ResultLogPath)) {
        [System.IO.File]::WriteAllText($ResultLogPath, ($lines -join "`n"), (New-Object System.Text.UTF8Encoding($false)))
    }
    exit 1
}
