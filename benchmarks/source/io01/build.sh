#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
export PS5_PAYLOAD_SDK="${PS5_PAYLOAD_SDK:-/opt/ps5-payload-sdk}"
CC="$PS5_PAYLOAD_SDK/bin/prospero-clang"
test -x "$CC" || { echo "Missing $CC"; exit 1; }
python3 test.py
out=$(mktemp -d "$HOME/monkey-io-XXXXXXXX")
echo "Output $out"
cp bench.c configure.py "$out/"
cd "$out"
python3 configure.py
"$CC" -O2 -Wall -Wextra -std=gnu11 bench.c -o monkey-io.elf -lc -lkernel_web -lSceLibcInternal -lSceNet 2>&1 | tee build.log
test -s monkey-io.elf
sha256sum monkey-io.elf | tee SHA256SUMS
printf 'ELF ready %s/monkey-io.elf\n' "$out"
printf '%s\n' "$out" > "$HOME/.monkey-io-latest"
