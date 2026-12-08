#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
SRC="$ROOT/Monkey-Network-Server-v1.2.0/source"
OUT="$ROOT/build/server"
mkdir -p "$OUT"
cd "$SRC"
command -v go >/dev/null || { echo 'Go 1.23 or compatible newer version is required'; exit 2; }
go test ./...
go vet ./...
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -o "$OUT/monkey-network-linux-x64" .
CGO_ENABLED=0 GOOS=linux GOARCH=arm64 go build -o "$OUT/monkey-network-linux-arm64" .
CGO_ENABLED=0 GOOS=windows GOARCH=amd64 go build -tags desktop -ldflags '-H=windowsgui -s -w' -o "$OUT/MonkeyNetworkServer.exe" .
if [[ "${MONKEY_BUILD_GTK:-0}" == 1 ]]; then
 CGO_ENABLED=1 GOOS=linux GOARCH=amd64 go build -tags desktop -o "$OUT/monkey-network-desktop" .
fi
printf 'Server builds: %s\n' "$OUT"
