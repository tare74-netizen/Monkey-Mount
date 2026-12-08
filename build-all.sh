#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
bash "$ROOT/build-servers.sh"
bash "$ROOT/MonkeyMount-v44-SOURCEGUARD-RC2/scripts/build_network_wsl.sh"
