#!/usr/bin/env bash
# Fetch exactly the upstream v0.5.1 release, never substitute latest or overwrite the 0.5.0 input.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIR="$ROOT/vendor/kraken-runtime/vendor/ampr-emu-ng"
if [[ -n "${AMPR_051_FILE:-}" ]]; then AMPR_051_FILE=$(realpath "$AMPR_051_FILE"); fi
cd "$DIR"
ASSET=libSceAmpr-0.5.1.sprx
if [[ -f "$ASSET" ]]; then
  sha256sum -c --strict SHA256SUMS-0.5.1
  exit 0
fi
TMP=$(mktemp "$DIR/.ampr-051.XXXXXXXX")
trap 'rm -f -- "$TMP"' EXIT
# Optional local release file for a fully offline build after download.
if [[ -n "${AMPR_051_FILE:-}" ]]; then
  cp -- "$AMPR_051_FILE" "$TMP"
else
  curl -fL --proto '=https' --proto-redir '=https' --retry 2 --connect-timeout 20 \
    'https://github.com/quer3q/ampr-emu-ng/releases/download/v0.5.1/libSceAmpr.sprx' -o "$TMP"
fi
EXPECTED=$(awk '$2=="libSceAmpr-0.5.1.sprx" {print $1}' SHA256SUMS-0.5.1)
printf '%s  %s\n' "$EXPECTED" "$TMP" | sha256sum -c --strict -
mv -- "$TMP" "$ASSET"
sha256sum -c --strict SHA256SUMS-0.5.1
