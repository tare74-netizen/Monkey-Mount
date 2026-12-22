#!/usr/bin/env bash
# Runs INSIDE the PS5 Rust SDK Docker image. No shell interpolation or nested quotes.
set -euo pipefail
# PATH must include the Rust image cargo proxies even with a custom CARGO_HOME.
export PATH="/usr/local/cargo/bin:/usr/lib/llvm-19/bin:$PATH"
export RUSTUP_HOME=/usr/local/rustup
if ! command -v cargo >/dev/null 2>&1; then
  echo "ERROR: Cargo missing inside Docker image (expected /usr/local/cargo/bin/cargo)" >&2
  ls -l /usr/local/cargo/bin /usr/local/rustup 2>&1 || true
  exit 2
fi
cargo --version
rustc --version
cd /work
# Build the complete PS5 ELF.
UP=vendor/kraken-runtime
MONKEY_VERSION="$(cat "$UP/src/monkey_version.txt")"
export MONKEY_BUILD_ID="$(date -u +%Y%m%dT%H%M%SZ)-$(sha256sum SHA256SUMS | cut -c1-12)"
OUT=build/network-full
CC="$PS5_PAYLOAD_SDK/bin/prospero-clang"
(cd "$UP/vendor/ampr-emu-ng" && sha256sum -c --ignore-missing --strict SHA256SUMS && sha256sum -c --strict SHA256SUMS-0.5.1)
(cd "$UP/vendor/dlc_emu" && sha256sum -c --strict SHA256SUMS)
(cd "$UP/vendor/pgo_stub" && sha256sum -c --strict SHA256SUMS)
mkdir -p "$OUT/shim"
for src in ps5/shim/freebsd11.c ps5/shim/syscalls.S ps5/compat.c ps5/usb.c; do
  stem=$(basename "${src%.*}")
  "$CC" -O2 -Wall -Wextra -Werror -c "$UP/$src" -o "$OUT/shim/$stem.o"
done
"$CC" -O2 -Wall -Wextra -Werror -I/opt/sqlite -c "$UP/ps5/appdb.c" -o "$OUT/shim/appdb.o"
"$CC" -O2 -DSQLITE_THREADSAFE=1 -DSQLITE_OMIT_LOAD_EXTENSION -DSQLITE_DEFAULT_MEMSTATUS=0 \
    -c /opt/sqlite/sqlite3.c -o "$OUT/shim/sqlite3.o"
export RUSTC_BOOTSTRAP=1
export CARGO_TARGET_X86_64_PS5_FREEBSD_RUSTFLAGS="--cfg libc_unstable_freebsd_version=\"11\""
export CARGO_TARGET_DIR=/work/$OUT
export CARGO_TARGET_X86_64_PS5_FREEBSD_LINKER="$CC"
export CC_x86_64_ps5_freebsd="$CC"
export AR_x86_64_ps5_freebsd="$PS5_PAYLOAD_SDK/bin/prospero-ar"
cargo build --manifest-path "$UP/Cargo.toml" --release --lib --locked \
  --features monkey-runtime \
  --target "$UP/ps5/x86_64-ps5-freebsd.json" \
  -Z json-target-spec -Z build-std=std,panic_abort -Z build-std-features=panic-unwind
LIB="$OUT/x86_64-ps5-freebsd/release/libmonkey_kraken_runtime.a"
test -s "$LIB" || { echo "ERROR: no real runtime .a at $LIB" >&2; exit 3; }
llvm-nm -g "$LIB" > "$OUT/kraken-runtime.symbols.txt"
grep -Fq "mvd_kraken_runtime_main" "$OUT/kraken-runtime.symbols.txt" || { echo "ERROR: full runtime entrypoint absent" >&2; exit 3; }
grep -Fq "mvd_kraken_open" "$OUT/kraken-runtime.symbols.txt" || { echo "ERROR: reader ABI absent" >&2; exit 3; }
SHIMS=""
for stem in freebsd11 syscalls compat usb appdb sqlite3; do
  SHIMS="$SHIMS $OUT/shim/$stem.o"
done
WRAPS=$(tr "\n" " " < "$UP/ps5/shim/syscalls.link")
WRAPS="$WRAPS -Wl,--wrap=fcntl -Wl,--wrap=cpuset_getaffinity -Wl,--error-limit=0"
# ONE real Kraken manager, no LVD, no old C HTTP service, no parallel mount owner.
# Rust Kraken serves the current alpha12 interface on PS5 LAN :18765.
ELF="build/monkey mount v${MONKEY_VERSION}.elf"
"$CC" -O2 -Wall -Wextra -Werror -std=gnu11 -o "$ELF" \
  -DMONKEY_VERSION="\"$MONKEY_VERSION\"" ps5-kraken-only/kraken_main.c "$LIB" $SHIMS $WRAPS \
  -ldl -lunwind -lc -lkernel_web -lSceLibcInternal -lSceNet -lSceSsl \
  -lSceHttp -lSceSystemService -lSceUserService -lSceNotification \
  -lSceAppInstUtil -lSceIpmi
test -s "$ELF"
# Fail the build if the real Kraken entrypoint or new UI is missing.
if ! grep -Fq "mvd_kraken_runtime_main" "$OUT/kraken-runtime.symbols.txt"; then
  echo "ERROR: full Kraken runtime missing" >&2; exit 3
fi
if ! grep -aF "Monkey Mount" "$ELF" >/dev/null; then
  echo "ERROR: final ELF lacks the real alpha12 UI" >&2; exit 3
fi
grep -aF "Uninstall from Home" "$ELF" >/dev/null
grep -aF "Banana Network" "$ELF" >/dev/null
# Ensure the retired helper cannot silently reappear in the binary.
if grep -aEq 'MONKEY_SAVE_MINION_V1_READY|/api/monkey/save-helper|/data/MonkeySave/MonkeySave.elf' "$ELF"; then
  echo 'ERROR: retired helper linked into ELF' >&2; exit 3
fi
llvm-readelf -h "$ELF" > "$ELF.readelf.txt"
sha256sum "$ELF" > "$ELF.sha256"
echo "MONKEY_KRAKEN_HOME_UNINSTALL_BUILD_OK /work/$ELF"
echo "Rust: Monkey Mount v${MONKEY_VERSION}; build ${MONKEY_BUILD_ID}; automatic PKG/FPKG, manual folder chain; KRKN00001 unchanged; no FF/LVD."
echo "Network ZSTD Home install and isolated AMPR runtime enabled; console verification pending."

