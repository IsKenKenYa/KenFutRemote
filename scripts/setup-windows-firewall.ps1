#Requires -RunAsAdministrator
<#
.SYNOPSIS
    One-click Windows Firewall setup for KenFutRemote (Private & Domain networks only, never Public Wi-Fi).
    Opens UDP :52888 (LAN Direct TLS 1.3 bootstrap) and UDP :52889 (kfr-media-v1 QUIC media stream)
    plus app-scoped inbound allow rules for KenFutRemote.WinUI.exe and kfrd.exe.
#>
param(
    [Parameter(Mandatory = $false)]
    [string]$WinUIExe = "",
    [Parameter(Mandatory = $false)]
    [string]$KfrdExe = ""
)

$ErrorActionPreference = "Stop"

function Ensure-UdpInboundRule([string]$Name, [int]$Port) {
    $existing = Get-NetFirewallRule -DisplayName $Name -ErrorAction SilentlyContinue
    if ($existing) {
        Enable-NetFirewallRule -DisplayName $Name | Out-Null
    } else {
        New-NetFirewallRule `
            -DisplayName $Name `
            -Direction Inbound `
            -Protocol UDP `
            -LocalPort $Port `
            -Profile Private,Domain `
            -Action Allow | Out-Null
    }
}

function Ensure-AppInboundRule([string]$Name, [string]$ProgramPath) {
    if ([string]::IsNullOrWhiteSpace($ProgramPath) -or -not (Test-Path $ProgramPath)) {
        return
    }
    $existing = Get-NetFirewallRule -DisplayName $Name -ErrorAction SilentlyContinue
    if ($existing) {
        Set-NetFirewallRule -DisplayName $Name -Program $ProgramPath -Enabled True -Profile Private,Domain -Action Allow | Out-Null
    } else {
        New-NetFirewallRule `
            -DisplayName $Name `
            -Direction Inbound `
            -Program $ProgramPath `
            -Profile Private,Domain `
            -Action Allow | Out-Null
    }
}

Ensure-UdpInboundRule "KenFutRemote LAN Direct UDP 52888" 52888
Ensure-UdpInboundRule "KenFutRemote Media Stream UDP 52889" 52889
Ensure-AppInboundRule "KenFutRemote Client (Private LAN)" $WinUIExe
Ensure-AppInboundRule "KenFutRemote Daemon (Private LAN)" $KfrdExe
