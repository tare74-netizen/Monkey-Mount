[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$Payload,
    [Parameter(Mandatory=$true)][string]$Output
)
$ErrorActionPreference = 'Stop'
$Payload = (Resolve-Path -LiteralPath $Payload).Path
if (!(Test-Path -LiteralPath (Join-Path $Payload 'MonkeyNetworkServer.exe') -PathType Leaf)) {
    throw 'Build and verify the Windows executable first.'
}
if (!(Test-Path -LiteralPath (Join-Path $Payload 'README-NATIVE.txt') -PathType Leaf)) {
    throw 'Missing README-NATIVE.txt in payload.'
}
$Output = [IO.Path]::GetFullPath($Output)
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$command = Get-Command ISCC.exe -ErrorAction SilentlyContinue
$compiler = if ($command) { $command.Source } else { $null }
if (!$compiler) {
    $dirs = @($env:LOCALAPPDATA, ${env:ProgramFiles(x86)}, $env:ProgramFiles) | Where-Object { $_ }
    foreach ($dir in $dirs) {
        foreach ($sub in @('Programs\Inno Setup 6', 'Inno Setup 6')) {
            $candidate = Join-Path (Join-Path $dir $sub) 'ISCC.exe'
            if (Test-Path -LiteralPath $candidate) { $compiler = $candidate; break }
        }
        if ($compiler) { break }
    }
}
if (!$compiler) { throw 'Inno Setup 6 compiler (ISCC.exe) is required. No installation or download was performed.' }
& $compiler "/DPayloadDir=$Payload" "/DSetupOutput=$Output" (Join-Path $PSScriptRoot 'MonkeyNetworkServer.iss')
if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)." }
$setup = Join-Path $Output 'MonkeyNetworkServer-5-Native-Setup-x64.exe'
if (!(Test-Path -LiteralPath $setup -PathType Leaf)) { throw 'Installer output missing.' }
Get-FileHash -LiteralPath $setup -Algorithm SHA256
