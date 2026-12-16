#!/usr/bin/env bash
# Build ONE PS5 ELF using the Monkey v0.4.9 features ported to upstream Kraken v0.3.1 and alpha12 UI. NO LVD.
# Does not alter other installed payloads or source game files. Requires Docker
# in WSL, as upstream does, for FreeBSD11-compatible Rust std and PS5 SDK.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
command -v docker >/dev/null || { echo 'ERROR: Docker required for full Kraken Rust runtime' >&2; exit 2; }
UP="$ROOT/vendor/kraken-runtime"
# Prepare the pinned, verified build inputs before checking the complete manifest.
REPO="$(dirname "$ROOT")"
(cd "$REPO" && sha256sum -c --quiet SOURCE-SHA256SUMS)
python3 "$REPO/scripts/prepare-upstream-inputs.py" --fetch
(cd "$ROOT" && sha256sum -c --quiet SHA256SUMS)
bash scripts/prepare_ampr_051.sh
bash scripts/build_banana_ampr.sh
grep -Fq 'MONKEY_HOME_UNINSTALL_V1' "$UP/src/web.rs"
grep -Fq 'Uninstall from Home' "$UP/src/ui.html"
python3 scripts/check_rendered_ui.py "$UP/src/ui.html" "$ROOT/newui/monkey-kraken-home-uninstall-ready.html"
# Preserve KRKN00001: not MNKY00001; no new Home tile worker or shortcut.
grep -Fq 'const TILE_ID: &str = "KRKN00001";' "$UP/src/register.rs" || { echo 'ERROR: tile id drift' >&2; exit 2; }
if grep -Fq 'MNKY00001' "$UP/src/register.rs"; then echo 'ERROR: forbidden new tile ID' >&2; exit 2; fi
# Same SDK / Kraken v0.3.1 Rust compilation path as known working OwnedCache V2.
docker build -t monkeyvd-kraken-ps5 -f "$UP/ps5/Dockerfile" "$UP/ps5"
mkdir -p "$ROOT/build/network-full" "$ROOT/build/network-cargo"
docker run --rm --user "$(id -u):$(id -g)" -e HOME=/tmp \
  -e CARGO_HOME=/work/build/network-cargo \
  -v "$ROOT:/work" -w /work monkeyvd-kraken-ps5 \
  bash /work/scripts/build_network_in_docker.sh
