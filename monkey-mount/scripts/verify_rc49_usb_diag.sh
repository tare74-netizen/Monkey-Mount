#!/usr/bin/env bash
# USB source locator and diagnostic candidate verification; no PS5 ELF/SPRX linking.
set -Eeuo pipefail

ROOT="$(git rev-parse --show-toplevel)"
cd "$ROOT"
B="$(realpath -m "${1:?Usage: verify_rc49_usb_diag.sh LOG_DIRECTORY}")"
mkdir -p "$B/target"
exec > >(tee -a "$B/usb-diagnostics-verification.log") 2>&1
trap 'rc=$?; echo "=== USB DIAGNOSTICS VERIFICATION FAILED ($rc) ==="; echo "Line: $LINENO"; echo "Logs: $B"; exit "$rc"' ERR

BASE=1e4136eb791ddfb4ebc1c9ab8faf4942260e957f
REV="$(git rev-parse HEAD)"
git merge-base --is-ancestor "$BASE" "$REV"
git diff --exit-code
git diff --cached --exit-code
git log -2 --oneline
git diff --check "$BASE" "$REV"
git diff --name-only "$BASE" "$REV" > "$B/modified-files.txt"
if grep -E '/pack/|/ssd_map.rs$|/ssd.rs$|/reader.rs$|/protocol.rs$' "$B/modified-files.txt"; then
    echo "Unexpected read path change"; exit 1
fi

echo "=== USB SOURCE LOCATOR SOURCE INTEGRITY ==="
python3 - "$ROOT" <<'PY_SRC'
from pathlib import Path
import sys
r=Path(sys.argv[1])/"monkey-mount"
runtime_names=["ampr-053","ampr-network-runtime-050","ampr-network-runtime-051","ampr-network-runtime","ampr-network-runtime-054"]
parts=[]
for runtime in runtime_names:
    s=(r/runtime/"crates/ampr-sys/src/rt/banana_network/mod.rs").read_text()
    a=s.index("// This is a physical USB source locator")
    b=s.index("fn usb_read_one",a)
    part=s[a:b]
    for token in ["st_ino","st_dev","st_mtim","st_ctim","file_stamp(","stamp_bytes","USB_STAMP_MISMATCH"]:
        assert token not in part,(runtime,token)
    assert 'regular_file_size(fd,telemetry::USB_VOLUME_STAT,vol,at)?!=expected' in part
    assert 'ampr_format::zstd::volume_header(&header,index,v)' in part
    assert 'read(s.fd)' in part
    parts.append(part)
assert all(p==parts[0] for p in parts)
m=(r/"vendor/kraken-runtime/src/network_launch.rs").read_text()
assert 'atomic_bytes(&app0.join("banana-replicas.bin"),&network::usb_runtime_locator(&plan)?,0o644)?;' in m
print("PASS: all five USB runtime read paths use shared index + source root, no stored file identity")
PY_SRC

echo "=== UI DIAGNOSTICS TESTS ==="
node <<'JS'
const fs=require('node:fs'),vm=require('node:vm'),assert=require('node:assert/strict');
const paths=[
'monkey-mount/vendor/kraken-runtime/src/ui.html',
'monkey-mount/newui/monkey-kraken-home-uninstall-ready.html',
'network-server/5.0.0-dev/rust/ui/index.html'
];
const texts=paths.map(p=>fs.readFileSync(p,'utf8'));
assert.equal(texts[0],texts[1]);
for (const html of texts) {
 const script=html.match(/<script>([\s\S]*?)<\/script>/)[1];
 new vm.Script(script);
}
const html=texts[2];
const begin=html.indexOf('function renderUsbDiagnostics(');
const end=html.indexOf('function renderSource(',begin);
let got;
const c=vm.createContext({show:(id,value)=>{assert.equal(id,'usbDiagnostics');got=value;}});
vm.runInContext(html.slice(begin,end),c);
vm.runInContext('renderUsbDiagnostics({})',c);
assert(got.includes('not proof'));
c.data={usb_diagnostics:[{stage:'volume stamp mismatch',volume:9,offset:'262144',errno:null,session:'123',archive:'aabb',stamps:[{field:'ino',expected:'3',actual:'18446744073709551614',matches:false}]}]};
vm.runInContext('renderUsbDiagnostics(data)',c);
assert(got.includes('18446744073709551614 [DIFF]'));
assert(got.includes('errno —'));
assert(got.includes('PAK 009'));
console.log('PASS: identical PS5 UI copies, JS syntax, exact diagnostic fields');
JS

echo "=== SERVER FULL REGRESSION ==="
export CARGO_NET_OFFLINE=true
(
    cd "$ROOT/network-server/5.0.0-dev/rust"
    CARGO_TARGET_DIR="$B/target/server" cargo test --locked --offline
)
echo "=== SERVER PASS ==="

echo "=== EXTRACTED MANAGER HOST COMPARISON TEST ==="
# Run the actual std-only replica comparison and its source test without
# linking the full PS5 Manager (which imports console-only kernel symbols).
python3 - "$ROOT" "$B" <<'PY'
from pathlib import Path
import sys
root, out=map(Path,sys.argv[1:])
s=(root/'monkey-mount/vendor/kraken-runtime/src/network.rs').read_text()
a=s.index('const REPLICA_MAX_ROOTS:')
b=s.index('pub(crate) fn split_plan(',a)
t=s.index('#[cfg(test)]\nmod usb_preflight_tests {')
header='''use std::{fs,io,io::Read,path::Path};
fn err(s:impl Into<String>)->io::Error {io::Error::other(s.into())}
fn now()->u128 {std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis()}
'''
(out/'usb-preflight-test.rs').write_text(header+s[a:b]+s[t:])
PY
rustc --edition 2021 --test "$B/usb-preflight-test.rs" -o "$B/usb-preflight-test"
"$B/usb-preflight-test"
echo "=== MANAGER REPLICA COMPARISON TEST PASS ==="

echo "=== FIVE HOST RUNTIME LIBRARY TEST SUITES ==="
SDK=/opt/ps5-payload-sdk
SNAP="$HOME/monkey-backups/dualll-dependencies-20261222-090207"
RUNTIMES=(ampr-network-runtime-050 ampr-network-runtime-051 ampr-network-runtime ampr-053 ampr-network-runtime-054)
for runtime in "${RUNTIMES[@]}"; do
    (
        cd "$ROOT/monkey-mount/$runtime"
        CARGO_TARGET_DIR="$B/target/$runtime-host" cargo test --locked --offline --lib -p ampr-format -p ampr-sys
    )
    echo "=== $runtime HOST PASS ==="
done

echo "=== FIVE PS5 RUNTIME TYPECHECKS ==="
test -x "$SDK/bin/prospero-clang"
test -x "$SDK/bin/prospero-ar"
for runtime in "${RUNTIMES[@]}"; do
    (
        cd "$ROOT/monkey-mount/$runtime"
        if [[ ! -f ps5/target/x86_64-ps5-freebsd.json ]]; then
            install -D -m644 "$SNAP/dependencies/source-files/$runtime/ps5/target/x86_64-ps5-freebsd.json" ps5/target/x86_64-ps5-freebsd.json
        fi
        export CARGO_TARGET_DIR="$B/target/$runtime-ps5-check"
        export RUSTC_BOOTSTRAP=1
        export CC_x86_64_ps5_freebsd="$SDK/bin/prospero-clang"
        export AR_x86_64_ps5_freebsd="$SDK/bin/prospero-ar"
        export CRATE_CC_NO_DEFAULTS=1
        export CFLAGS_x86_64_ps5_freebsd="-O3 -fPIC -ffunction-sections -fdata-sections -DZSTD_LEGACY_SUPPORT=0 -DZSTD_TRACE=0"
        export AMPR_INTERNAL_POOL_SIZE=0x9030000 AMPR_PACK_WORKERS=4 AMPR_PACK_PIPELINES=12
        export AMPR_PACK_LIBC_HOOKS=0xfff AMPR_GIT_REV=usbdiag AMPR_BETA=0
        cargo check --locked --offline -Z build-std=core,alloc -Z json-target-spec \
          --release --target ps5/target/x86_64-ps5-freebsd.json -p ampr-sys
    )
    echo "=== $runtime PS5 TYPECHECK PASS ==="
done

echo "=== MANAGER TYPECHECK USING EXACT PRIOR LIVE BUILD INPUTS ==="
# Checked old binaries are include_bytes inputs only. Never run or rebuild them.
LIVE=""
while IFS= read -r -d '' f; do
    if [[ "$(cat "$f")" == d92dd7618317c9b4ec3a3161cafabaa8df7f5ad2 ]]; then
        d="$(dirname "$f")"
        if [[ -f "$d/NETWORK-SHA256SUMS" && -d "$d/monkey-mount" ]] &&
            (cd "$d/monkey-mount"; sha256sum --status -c "$d/NETWORK-SHA256SUMS"); then
            LIVE="$d"; break
        fi
    fi
done < <(find "$HOME/monkey-backups" -maxdepth 2 -name revision -type f -print0)
if [[ -z "$LIVE" ]]; then
    echo "Verified CONTROL-STREAM-1A live build inputs unavailable; Manager check cannot run."
    exit 1
fi
echo "Live inputs: $LIVE"
test -d "$SNAP/dependencies/network-cargo"
cp -a --reflink=auto "$SNAP/dependencies/network-cargo" "$B/"
M="$ROOT/monkey-mount"
UP=vendor/kraken-runtime
install_input(){
    local f="$1"
    if git -C "$ROOT" ls-files --error-unmatch "monkey-mount/$f" >/dev/null 2>&1; then
        cmp "$LIVE/monkey-mount/$f" "$M/$f"
    else
        install -D -m644 "$LIVE/monkey-mount/$f" "$M/$f"
    fi
}
for d in banana-ampr-network-050 banana-ampr-network-051 banana-ampr-network banana-ampr-network-053 banana-ampr-network-054; do
    install_input "$UP/vendor/$d/libSceAmpr.sprx"
done
install_input "$UP/vendor/ampr-emu-ng/libSceAmpr-0.5.4.sprx"
install -D -m644 "$M/kraken-reader/src/lib.rs" "$M/$UP/target/ps5/.kraken-reader-src/lib.rs"
mkdir -p "$B/target/manager"
IMAGE=sha256:807e69f20166ac113cf1756432f5dcbdca36ee9249900a1641105d92a5a1d4b8
docker image inspect "$IMAGE" >/dev/null
docker run --rm --network none --user "$(id -u):$(id -g)" \
  -e HOME=/tmp -e CARGO_HOME=/cargo-cache -e CARGO_NET_OFFLINE=true -e CARGO_BUILD_JOBS=3 \
  -e MONKEY_BUILD_ID=usb-diagnostic-source-check \
  -v "$M:/work" -v "$B/network-cargo:/cargo-cache" -v "$B/target/manager:/check-target" \
  -w /work "$IMAGE" bash -se <<'DOCKER'
export PATH="/usr/local/cargo/bin:/usr/lib/llvm-19/bin:$PATH"
export RUSTUP_HOME=/usr/local/rustup
export RUSTC_BOOTSTRAP=1
export CARGO_TARGET_X86_64_PS5_FREEBSD_RUSTFLAGS='--cfg libc_unstable_freebsd_version="11"'
export CARGO_TARGET_DIR=/check-target
export CARGO_TARGET_X86_64_PS5_FREEBSD_LINKER="$PS5_PAYLOAD_SDK/bin/prospero-clang"
export CC_x86_64_ps5_freebsd="$PS5_PAYLOAD_SDK/bin/prospero-clang"
export AR_x86_64_ps5_freebsd="$PS5_PAYLOAD_SDK/bin/prospero-ar"
cargo check --manifest-path vendor/kraken-runtime/Cargo.toml --release --lib --locked --offline \
  --features monkey-runtime --target vendor/kraken-runtime/ps5/x86_64-ps5-freebsd.json \
  -Z json-target-spec -Z build-std=std,panic_abort -Z build-std-features=panic-unwind
DOCKER
echo "=== MANAGER PS5 TYPECHECK PASS ==="

git diff --exit-code
git diff --cached --exit-code
test "$(git rev-parse HEAD)" = "$REV"
echo "=== KABOOM USB SOURCE LOCATOR / DIAGNOSTICS TEST / TYPECHECK PASS ==="
echo "=== SHAZAM ==="
echo "No new PS5 ELF, SPRX or deployment. Live diagnosis still unverified."
echo "Logs: $B"
