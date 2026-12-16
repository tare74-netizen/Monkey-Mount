#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

build_pair() {
  local src_dir="$1"
  local dst_name="$2"
  local use_ps5_build_docker="$3"
  local full_src="$ROOT/$src_dir"
  local dst="$ROOT/vendor/kraken-runtime/vendor/$dst_name"

  test -d "$full_src" || { echo "ERROR: missing source dir $full_src" >&2; exit 2; }
  cd "$full_src"

  if [ "$use_ps5_build_docker" = "1" ]; then
    bash ps5/build-docker.sh verify AMPR_MEM_REPORT=0
    local sprx_out=""
    if [ -f "out/release/libSceAmpr.sprx" ]; then
      sprx_out="out/release/libSceAmpr.sprx"
    elif [ -f "libSceAmpr.sprx" ]; then
      sprx_out="libSceAmpr.sprx"
    else
      echo "ERROR: libSceAmpr.sprx not produced in $full_src" >&2
      exit 2
    fi
    mkdir -p "$dst"
    install -m 644 "$sprx_out" "$dst/libSceAmpr.sprx"
  else
    bash ps5/build-docker.sh verify OUT=out/release AMPR_MEM_REPORT=0
    mkdir -p "$dst"
    install -m 644 out/release/libSceAmpr.sprx "$dst/libSceAmpr.sprx"
  fi

  sha256sum "$dst/libSceAmpr.sprx"
}

build_pair "ampr-network-runtime" "banana-ampr-network" "0"
build_pair "ampr-network-runtime-051" "banana-ampr-network-051" "0"

if [ -d "$ROOT/ampr-053" ] && [ -f "$ROOT/ampr-053/ps5/build-docker.sh" ]; then
  build_pair "ampr-053" "banana-ampr-network-053" "1"
else
  echo "NOTE: ampr-053 ps5 build script not present; skipping banana-ampr-network-053" >&2
fi
