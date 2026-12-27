# SPDX-License-Identifier: GPL-3.0-or-later
param(
    [ValidateSet('Open','Start','Restart','Stop','Firewall','RemoveFirewall')]
    [string] $Action = 'Open'
)
$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot 'MonkeyNetworkServer.exe'
$data = Join-Path $env:LOCALAPPDATA 'MonkeyNetworkServer'
$config = Join-Path $data 'monkey-server.json'
$rule = 'MonkeyNetworkServer-Rust-PrivateLAN'
function Show-Error([string]$message) {
    if ($env:CI -eq "true") { [Console]::Error.WriteLine($message); return }
    Add-Type -AssemblyName System.Windows.Forms
    [void][System.Windows.Forms.MessageBox]::Show($message, 'Monkey Network Server')
}
function Get-OwnedServer {
    @(Get-Process -Name MonkeyNetworkServer -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq $exe })
}
function Stop-OwnedServer {
    # Never stop an older installation or another executable.
    foreach ($process in (Get-OwnedServer)) {
        Stop-Process -Id $process.Id -ErrorAction Stop
        if (!$process.WaitForExit(10000)) { throw 'Server did not stop.' }
    }
}
try {
    if ($Action -in @('Firewall','RemoveFirewall')) {
        $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
        if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            $arguments = '-NoProfile -ExecutionPolicy Bypass -File "' + $PSCommandPath + '" -Action ' + $Action
            $child = Start-Process -FilePath 'powershell.exe' -ArgumentList $arguments -Verb RunAs -Wait -PassThru
            if ($child.ExitCode -ne 0) { throw 'Firewall change failed or was cancelled.' }
            exit 0
        }
        Get-NetFirewallRule -Name $rule -ErrorAction SilentlyContinue | Remove-NetFirewallRule
        if ($Action -eq 'Firewall') {
            New-NetFirewallRule -Name $rule -DisplayName 'Monkey Network Server (private LAN)' -Direction Inbound -Action Allow -Profile Private -Protocol TCP -LocalPort 18773,18775 -RemoteAddress LocalSubnet -Program $exe | Out-Null
        }
        exit 0
    }
    New-Item -ItemType Directory -Force -Path $data | Out-Null
    if (!(Test-Path -LiteralPath $config)) {
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'default-config.json') -Destination $config
    }
    # Serialize Start/Restart/Stop within this user session.
    $mutex = [System.Threading.Mutex]::new($false, 'Local\MonkeyNetworkServer-Rust-Launcher')
    $locked = $false
    try {
        try { $locked = $mutex.WaitOne(30000) }
        catch [System.Threading.AbandonedMutexException] { $locked = $true }
        if (!$locked) { throw 'Another launcher operation is in progress.' }
        if ($Action -in @('Stop','Restart')) { Stop-OwnedServer }
        if ($Action -eq 'Stop') { exit 0 }
        if (!(Get-OwnedServer)) {
            $ports = @(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | Where-Object { $_.LocalPort -in @(18773,18774,18775) })
            if ($ports.Count -gt 0) { throw 'A Monkey Network port is already in use. Stop the previous server installation first.' }
            Start-Process -FilePath $exe -ArgumentList ('--config "' + $config + '"') -WorkingDirectory $data -WindowStyle Hidden -RedirectStandardOutput (Join-Path $data 'server-stdout.log') -RedirectStandardError (Join-Path $data 'server-stderr.log') | Out-Null
        }
        $ready = $false
        for ($i=0; $i -lt 45; $i++) {
            $owned = @(Get-OwnedServer)
            if (!$owned.Count) { break }
            $listener = @(Get-NetTCPConnection -LocalPort 18774 -State Listen -ErrorAction SilentlyContinue | Where-Object { $_.OwningProcess -in $owned.Id })
            if ($listener.Count) {
                try {
                    $reply = Invoke-WebRequest -UseBasicParsing -Uri 'http://127.0.0.1:18774/api/state' -TimeoutSec 2
                    if ($reply.StatusCode -eq 200) { $ready = $true; break }
                } catch {}
            }
            Start-Sleep -Seconds 1
        }
        if (!$ready) { throw ('Server did not become ready. See logs in ' + $data) }
        if ($Action -in @('Open','Restart')) { Start-Process 'http://127.0.0.1:18774/' }
    } finally {
        if ($locked) { $mutex.ReleaseMutex() }
        $mutex.Dispose()
    }
} catch {
    Show-Error $_.Exception.Message
    exit 1
}
