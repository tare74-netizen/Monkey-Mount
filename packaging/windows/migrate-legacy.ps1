# SPDX-License-Identifier: GPL-3.0-or-later
# Retire only a verified native Windows Monkey scheduled task. Never delete library data.
param(
    [switch] $Accept,
    [switch] $Elevated,
    [string] $Token,
    [string] $ExpectedTask,
    [string] $ExpectedExe
)
$ErrorActionPreference = 'Stop'
$newExe = Join-Path $PSScriptRoot 'MonkeyNetworkServer.exe'
$launcher = Join-Path $PSScriptRoot 'launch.ps1'
$ps = Join-Path $PSHOME 'powershell.exe'
$names = @('Monkey Network Server 5','Monkey Network Server')
function Find-Legacy {
    $found = @()
    foreach ($name in $names) {
        $task = Get-ScheduledTask -TaskPath '\' -TaskName $name -ErrorAction SilentlyContinue
        if (!$task -or @($task.Actions).Count -ne 1) { continue }
        $action = $task.Actions[0]
        if (([string]$action.Arguments).Trim() -ne '--autostart') { continue }
        $file = [Environment]::ExpandEnvironmentVariables($action.Execute.Trim('"'))
        if ($file -notmatch '^[A-Za-z]:\\') { continue }
        $file = [IO.Path]::GetFullPath($file)
        if ([IO.Path]::GetFileName($file) -ne 'MonkeyNetworkServer.exe' -or
            $file -eq $newExe -or !(Test-Path -LiteralPath $file -PathType Leaf)) { continue }
        $dir = Split-Path -Parent $file
        if (!$action.WorkingDirectory -or [IO.Path]::GetFullPath($action.WorkingDirectory.Trim('"')).TrimEnd('\') -ne $dir.TrimEnd('\')) { continue }
        $found += [pscustomobject]@{Task=$task;Exe=$file;Dir=$dir}
    }
    if ($found.Count -gt 1) { throw 'Multiple legacy tasks detected; stop them manually before migration.' }
    if ($found.Count -eq 1) { return $found[0] }
}
function Owned-Processes([string]$path) {
    @(Get-Process -Name MonkeyNetworkServer -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq $path })
}
function New-Healthy {
    $ids = @(Owned-Processes $newExe | ForEach-Object Id)
    if (!$ids.Count) { return $false }
    $ports = @(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue |
        Where-Object { $_.OwningProcess -in $ids })
    if (!(($ports.LocalPort -contains 18773) -and ($ports.LocalPort -contains 18774))) { return $false }
    try {
        $response = Invoke-WebRequest -UseBasicParsing -Uri 'http://127.0.0.1:18774/api/state' -TimeoutSec 5
        return ($response.StatusCode -eq 200)
    } catch { return $false }
}
function Report([string]$message) {
    if ($env:CI -eq 'true') { [Console]::Error.WriteLine($message); return }
    Add-Type -AssemblyName System.Windows.Forms
    [void][System.Windows.Forms.MessageBox]::Show($message,'Monkey Network Server')
}
function Name-Event([string]$suffix) { 'Local\MonkeyNetworkServer-Legacy-' + $Token + '-' + $suffix }
function Stop-New {
    $p = Start-Process -FilePath $ps -ArgumentList ('-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "' + $launcher + '" -Action Stop') -WindowStyle Hidden -Wait -PassThru
    if ($p.ExitCode -ne 0) { throw 'The new server could not be stopped; legacy backup remains intact.' }
}
if ($Elevated) {
    # Open the handshake before making any change. An alternate administrator
    # without access to the original session's events cannot retire the old server.
    $ready = $null; $passed = $null; $failed = $null
    $legacy = $null; $backup = $null; $changed = $false; $newVerified = $false
    try {
        if ($Token -notmatch '^[a-f0-9]{32}$' -or $ExpectedTask -notin $names) { throw 'Invalid migration request.' }
        $ready = [System.Threading.EventWaitHandle]::OpenExisting((Name-Event 'ready'))
        $passed = [System.Threading.EventWaitHandle]::OpenExisting((Name-Event 'passed'))
        $failed = [System.Threading.EventWaitHandle]::OpenExisting((Name-Event 'failed'))
        $legacy = Find-Legacy
        if (!$legacy -or $legacy.Task.TaskName -ne $ExpectedTask -or $legacy.Exe -ne $ExpectedExe) { throw 'The legacy task changed; migration cancelled.' }
        # Do not follow junctions/symlinks for elevated file operations.
        $item = Get-Item -LiteralPath $legacy.Exe
        while ($item) {
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Legacy path contains a reparse point; migrate manually.' }
            $item = if ($item -is [IO.FileInfo]) { $item.Directory } else { $item.Parent }
        }
        $oldIds = @(Owned-Processes $legacy.Exe | ForEach-Object Id)
        if ($oldIds.Count -and @(Get-NetTCPConnection -State Established -ErrorAction SilentlyContinue | Where-Object { $_.OwningProcess -in $oldIds -and $_.LocalPort -eq 18773 }).Count) {
            throw 'The legacy server has active DATA clients. Close them before migrating.'
        }
        $name = $legacy.Task.TaskName
        $oldEnabled = $legacy.Task.Settings.Enabled
        $oldRunning = $legacy.Task.State -eq 'Running'
        $backup = Join-Path $legacy.Dir ('Monkey-legacy-backup-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '-' + $Token.Substring(0,8))
        New-Item -ItemType Directory -Path $backup | Out-Null
        $savedExe = Join-Path $backup 'MonkeyNetworkServer.exe'
        Copy-Item -LiteralPath $legacy.Exe -Destination $savedExe
        if ((Get-FileHash $savedExe).Hash -ne (Get-FileHash $legacy.Exe).Hash) { throw 'Legacy executable backup mismatch.' }
        $xml = Export-ScheduledTask -TaskName $name -TaskPath '\'
        $xml | Out-File -LiteralPath (Join-Path $backup 'scheduled-task.xml') -Encoding unicode
        foreach ($file in @('monkey-server.json','server.json','server-stdout.log','server-stderr.log')) {
            $source = Join-Path $legacy.Dir $file
            if (Test-Path -LiteralPath $source -PathType Leaf) {
                if (!((Get-Item -LiteralPath $source).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                    Copy-Item -LiteralPath $source -Destination $backup
                }
            }
        }
        @{task=$name;original_exe=$legacy.Exe;enabled=$oldEnabled;running=$oldRunning;backup=$backup} |
            ConvertTo-Json | Set-Content -LiteralPath (Join-Path $backup 'migration.json') -Encoding UTF8
        $changed = $true
        Disable-ScheduledTask -TaskName $name -TaskPath '\' | Out-Null
        if ($oldRunning) { Stop-ScheduledTask -TaskName $name -TaskPath '\' }
        for ($i=0; $i -lt 15 -and @(Owned-Processes $legacy.Exe).Count; $i++) { Start-Sleep -Seconds 1 }
        foreach ($process in (Owned-Processes $legacy.Exe)) {
            Stop-Process -Id $process.Id
            if (!$process.WaitForExit(10000)) { throw 'Legacy process did not stop.' }
        }
        [void]$ready.Set()
        $decision = [System.Threading.WaitHandle]::WaitAny(@($passed,$failed), 150000)
        if ($decision -ne 0 -or !(New-Healthy)) { throw 'New server did not pass migration readiness checks.' }
        $newVerified = $true
        # Revalidate the exact source task before retiring it.
        $current = Find-Legacy
        if (!$current -or $current.Task.TaskName -ne $name -or $current.Exe -ne $legacy.Exe) {
            throw 'Legacy task changed during migration; left intact.'
        }
        # Retire only the old executable; do not remove its directory or data.
        Move-Item -LiteralPath $legacy.Exe -Destination (Join-Path $backup 'retired-original.exe')
        try {
            Unregister-ScheduledTask -TaskName $name -TaskPath '\' -Confirm:$false
        } catch {
            Move-Item -LiteralPath (Join-Path $backup 'retired-original.exe') -Destination $legacy.Exe
            throw
        }
        exit 0
    } catch {
        $message = $_.Exception.Message
        if ($changed -and !$newVerified -and !(Owned-Processes $newExe)) {
            try {
                if ($oldEnabled) { Enable-ScheduledTask -TaskName $name -TaskPath '\' | Out-Null }
                if ($oldRunning) { Start-ScheduledTask -TaskName $name -TaskPath '\' }
                $message += ' Legacy task settings were restored.'
            } catch { $message += ' Rollback needs manual attention.' }
        } elseif ($changed) {
            $message += ' Legacy files were preserved and its task was left disabled to avoid a port conflict.'
        }
        if ($backup) { $message += "`nBackup: $backup" }
        Report $message
        exit 1
    } finally {
        foreach ($event in @($ready,$passed,$failed)) { if ($event) { $event.Dispose() } }
    }
}

try {
    $legacy = Find-Legacy
    if (!$legacy) { exit 0 }
    if (!$Accept) {
        Add-Type -AssemblyName System.Windows.Forms
        $message = "A previous Monkey Network Server installation was detected:`n$($legacy.Exe)`n`nBack up and retire it? Close active clients first. Existing settings and learning data are retained; incompatible legacy settings may need to be entered again."
        if ([System.Windows.Forms.MessageBox]::Show($message,'Monkey Network Server',[System.Windows.Forms.MessageBoxButtons]::YesNo,[System.Windows.Forms.MessageBoxIcon]::Question) -ne [System.Windows.Forms.DialogResult]::Yes) { exit 0 }
    }
    $Token = [Guid]::NewGuid().ToString('N')
    $ready = [System.Threading.EventWaitHandle]::new($false,[System.Threading.EventResetMode]::ManualReset,(Name-Event 'ready'))
    $passed = [System.Threading.EventWaitHandle]::new($false,[System.Threading.EventResetMode]::ManualReset,(Name-Event 'passed'))
    $failed = [System.Threading.EventWaitHandle]::new($false,[System.Threading.EventResetMode]::ManualReset,(Name-Event 'failed'))
    try {
        $helperArgs = '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "' + $PSCommandPath + '" -Elevated -Token ' + $Token + ' -ExpectedTask "' + $legacy.Task.TaskName + '" -ExpectedExe "' + $legacy.Exe + '"'
        $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
        if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            $helper = Start-Process -FilePath $ps -ArgumentList $helperArgs -WindowStyle Hidden -PassThru
        } else {
            $helper = Start-Process -FilePath $ps -ArgumentList $helperArgs -Verb RunAs -PassThru
        }
        $isReady = $false
        for ($i=0; $i -lt 75; $i++) {
            if ($ready.WaitOne(1000)) { $isReady = $true; break }
            if ($helper.HasExited) { break }
        }
        if (!$isReady) { [void]$failed.Set(); throw 'Legacy migration preparation did not complete.' }
        try {
            # Wait for the launcher alone. Its server child must stay running.
            $start = Start-Process -FilePath $ps -ArgumentList ('-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "' + $launcher + '" -Action Start') -WindowStyle Hidden -PassThru
            if (!$start.WaitForExit(100000)) {
                if (!$start.HasExited) { $start.Kill() }
                throw 'Server launcher timed out during migration.'
            }
            if ($start.ExitCode -ne 0 -or !(New-Healthy)) { throw 'New Rust server failed its readiness check.' }
            [void]$passed.Set()
        } catch {
            try { Stop-New } finally { [void]$failed.Set() }
            [void]$helper.WaitForExit(30000)
            throw
        }
        if (!$helper.WaitForExit(30000) -or $helper.ExitCode -ne 0) { throw 'Legacy retirement did not finish. Check the migration backup and old scheduled task.' }
    } finally {
        foreach ($event in @($ready,$passed,$failed)) { if ($event) { $event.Dispose() } }
    }
} catch {
    Report $_.Exception.Message
    exit 1
}
