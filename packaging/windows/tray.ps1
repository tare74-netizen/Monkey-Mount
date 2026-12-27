# SPDX-License-Identifier: GPL-3.0-or-later
param(
    [switch] $Open,
    [switch] $Shutdown,
    [switch] $SmokeTest
)
$ErrorActionPreference = 'Stop'
$mutexName = 'Local\MonkeyNetworkServer-Rust-Tray'
$eventName = 'Local\MonkeyNetworkServer-Rust-TrayExit'
$launcher = Join-Path $PSScriptRoot 'launch.ps1'
$exe = Join-Path $PSScriptRoot 'MonkeyNetworkServer.exe'
$iconPath = Join-Path $PSScriptRoot 'monkey-network-server.ico'
$ps = Join-Path $PSHOME 'powershell.exe'
$trayPath = $PSCommandPath
$appDir = $PSScriptRoot

if ($Shutdown) {
    try { $event = [System.Threading.EventWaitHandle]::OpenExisting($eventName) }
    catch [System.Threading.WaitHandleCannotBeOpenedException] { exit 0 }
    try { [void]$event.Set() } finally { $event.Dispose() }
    # Wait until the tray has released its icon, without starting another one.
    $waitMutex = [System.Threading.Mutex]::new($false, $mutexName)
    $locked = $false
    try {
        try { $locked = $waitMutex.WaitOne(15000) }
        catch [System.Threading.AbandonedMutexException] { $locked = $true }
        if (!$locked) { exit 1 }
    } finally {
        if ($locked) { $waitMutex.ReleaseMutex() }
        $waitMutex.Dispose()
    }
    exit 0
}

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$icon = [System.Drawing.Icon]::new($iconPath)
if ($SmokeTest) {
    $probe = [System.Windows.Forms.NotifyIcon]::new()
    $probe.Icon = $icon
    $probe.Text = 'Monkey Network Server'
    $probe.Dispose()
    $icon.Dispose()
    exit 0
}

function Start-Launcher([string] $Action) {
    $arguments = '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "' + $launcher + '" -Action ' + $Action
    Start-Process -FilePath $ps -ArgumentList $arguments -WindowStyle Hidden -PassThru
}
$mutex = [System.Threading.Mutex]::new($false, $mutexName)
$locked = $false
try {
    try { $locked = $mutex.WaitOne(0) }
    catch [System.Threading.AbandonedMutexException] { $locked = $true }
    if (!$locked) {
        # The existing tray remains the owner. A shortcut click can still open the UI.
        if ($Open) { Start-Launcher Open | Out-Null }
        exit 0
    }

    $quit = [System.Threading.EventWaitHandle]::new($false, [System.Threading.EventResetMode]::ManualReset, $eventName)
    [void]$quit.Reset()
    $context = [System.Windows.Forms.ApplicationContext]::new()
    $menu = [System.Windows.Forms.ContextMenuStrip]::new()
    $notify = [System.Windows.Forms.NotifyIcon]::new()
    $timer = [System.Windows.Forms.Timer]::new()
    $startup = Join-Path ([Environment]::GetFolderPath('Startup')) 'Monkey Network Server.lnk'
    $script:job = $null
    $script:exitWhenStopped = $false

    function Run-Action([string]$action, [bool]$exitAfter = $false) {
        if ($script:job -and !$script:job.HasExited) { return }
        $script:exitWhenStopped = $exitAfter
        $script:job = Start-Launcher $action
    }
    function Is-Running {
        @(Get-Process -Name MonkeyNetworkServer -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -eq $exe }).Count -gt 0
    }
    $status = [System.Windows.Forms.ToolStripMenuItem]::new('Starting...')
    $status.Enabled = $false
    $openItem = [System.Windows.Forms.ToolStripMenuItem]::new('Open dashboard')
    $startItem = [System.Windows.Forms.ToolStripMenuItem]::new('Start server')
    $restartItem = [System.Windows.Forms.ToolStripMenuItem]::new('Restart server')
    $stopItem = [System.Windows.Forms.ToolStripMenuItem]::new('Stop server')
    $autoItem = [System.Windows.Forms.ToolStripMenuItem]::new('Start at Windows sign-in')
    $exitItem = [System.Windows.Forms.ToolStripMenuItem]::new('Exit and stop server')
    $openItem.add_Click({ Run-Action Open })
    $startItem.add_Click({ Run-Action Start })
    $restartItem.add_Click({ Run-Action Restart })
    $stopItem.add_Click({ Run-Action Stop })
    $exitItem.add_Click({ Run-Action Stop $true })
    $autoItem.add_Click({
        try {
            if (Test-Path -LiteralPath $startup) {
                Remove-Item -LiteralPath $startup -Force
            } else {
                $shell = New-Object -ComObject WScript.Shell
                $link = $shell.CreateShortcut($startup)
                $link.TargetPath = $ps
                $link.Arguments = '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "' + $trayPath + '"'
                $link.WorkingDirectory = $appDir
                $link.IconLocation = $iconPath + ',0'
                $link.Save()
            }
            $autoItem.Checked = Test-Path -LiteralPath $startup
        } catch { [void][System.Windows.Forms.MessageBox]::Show($_.Exception.Message, 'Monkey Network Server') }
    })
    $notify.add_DoubleClick({ Run-Action Open })
    $menu.Items.AddRange([System.Windows.Forms.ToolStripItem[]]@($status, [System.Windows.Forms.ToolStripSeparator]::new(),
        $openItem, $startItem, $restartItem, $stopItem, $autoItem,
        [System.Windows.Forms.ToolStripSeparator]::new(), $exitItem))
    $notify.Icon = $icon
    $notify.Text = 'Monkey Network Server'
    $notify.ContextMenuStrip = $menu
    $notify.Visible = $true
    $timer.Interval = 750
    $timer.add_Tick({
        if ($quit.WaitOne(0)) {
            if (!$script:job -or $script:job.HasExited) { $context.ExitThread(); return }
        }
        if ($script:job -and $script:job.HasExited) {
            $succeeded = $script:job.ExitCode -eq 0
            $script:job.Dispose()
            $script:job = $null
            if ($script:exitWhenStopped -and $succeeded) { $context.ExitThread(); return }
            $script:exitWhenStopped = $false
        }
        $running = Is-Running
        $busy = [bool]$script:job
        $status.Text = if ($busy) {'Working...'} elseif ($running) {'Server running'} else {'Server stopped'}
        $notify.Text = 'Monkey Network Server - ' + $status.Text
        $openItem.Enabled = !$busy
        $startItem.Enabled = !$busy -and !$running
        $restartItem.Enabled = !$busy -and $running
        $stopItem.Enabled = !$busy -and $running
        $exitItem.Enabled = !$busy
        $autoItem.Checked = Test-Path -LiteralPath $startup
    })
    try {
        if ($Open) { Run-Action Open } else { Run-Action Start }
        $timer.Start()
        [System.Windows.Forms.Application]::Run($context)
    } finally {
        $timer.Stop()
        $timer.Dispose()
        $notify.Visible = $false
        $notify.Dispose()
        $menu.Dispose()
        $context.Dispose()
        $quit.Dispose()
    }
} finally {
    $icon.Dispose()
    if ($locked) { $mutex.ReleaseMutex() }
    $mutex.Dispose()
}
