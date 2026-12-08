$ErrorActionPreference = 'Stop'
$Root = $PSScriptRoot
$Src = Join-Path $Root 'Monkey-Network-Server-v1.2.0/source'
$Out = Join-Path $Root 'build/server'
New-Item -ItemType Directory -Force -Path $Out | Out-Null
Push-Location $Src
try {
    & go test ./...; if ($LASTEXITCODE -ne 0) { throw 'Go tests failed' }
    & go vet ./...; if ($LASTEXITCODE -ne 0) { throw 'Go vet failed' }
    $env:CGO_ENABLED='0'; $env:GOOS='windows'; $env:GOARCH='amd64'
    & go build -tags desktop -ldflags '-H=windowsgui -s -w' -o (Join-Path $Out 'MonkeyNetworkServer.exe') .
    if ($LASTEXITCODE -ne 0) { throw 'Windows build failed' }
} finally { Pop-Location }
