#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
for pair in 'ampr-network-runtime:banana-ampr-network' 'ampr-network-runtime-051:banana-ampr-network-051'; do
  cd "$ROOT/${pair%%:*}"
  bash ps5/build-docker.sh verify OUT=out/release AMPR_MEM_REPORT=0
  DST="$ROOT/vendor/kraken-runtime/vendor/${pair#*:}"
  mkdir -p "$DST"
  install -m 644 out/release/libSceAmpr.sprx "$DST/libSceAmpr.sprx"
  sha256sum "$DST/libSceAmpr.sprx"
done
