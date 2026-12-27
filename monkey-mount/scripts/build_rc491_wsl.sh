#!/usr/bin/env bash
# RC49.1: build a fresh archive using only cached dependencies from the earlier WSL build.
set -Eeuo pipefail
root=$(git rev-parse --show-toplevel)
cd "$root"
if [ "$#" -ne 1 ]; then
    echo "Usage: $0 <verified-dependency-snapshot>" >&2
    exit 2
fi
old=$(realpath -e "$1")
test -d "$old/dependencies/ampr-cargo"
test -d "$old/dependencies/network-cargo"
test -d "$old/dependencies/source-files"
test -f "$old/dependencies.sha256"
test -f "$old/original-inputs/vendor/kraken-runtime/vendor/ampr-emu-ng/libSceAmpr-0.5.4.sprx"
ref=$(git rev-parse --verify "${RC491_REF:-HEAD}^{commit}")
out=$(mktemp -d "$HOME/monkey-backups/rc49-dualll-XXXXXXXX")
echo "BUILD: $out"
exec > >(tee "$out/dualll.log") 2>&1
trap 'echo "STOP $LINENO | $out/dualll.log"' ERR
echo "$ref" | tee "$out/revision"
if [[ "${RC491_LOCAL_WORKTREE:-0}" == 1 ]]; then
    cp -a "$root/monkey-mount" "$out/monkey-mount"
    git diff --binary HEAD -- monkey-mount > "$out/local.patch"
else
    git archive "$ref" monkey-mount | tar -x -C "$out"
fi
cd "$out/monkey-mount"

mkdir -p build
for cache in ampr-cargo network-cargo; do
    cp -a --reflink=auto "$old/dependencies/$cache" build/
done
for d in ampr-network-runtime-050 ampr-network-runtime-051 ampr-network-runtime ampr-053 ampr-network-runtime-054; do
    for f in ps5/target/x86_64-ps5-freebsd.json ps5/prx/prx.script; do
        install -D -m644 "$old/dependencies/source-files/$d/$f" "$d/$f"
    done
done
f=vendor/kraken-runtime/vendor/ampr-emu-ng/libSceAmpr-0.5.4.sprx
install -D -m644 "$old/original-inputs/$f" "$f"
echo "61ad78cf0bcb8baa5f64d356139b501e696818dcf58dcd64828d0b1b2c753e15  $f" | sha256sum -c -
echo "842e4cc51b43dfd3c2635ef1e8bc3c2e95a9332842108c8ed0485c2652c4ddde  kraken-reader/src/lib.rs" | sha256sum -c -
install -D -m644 kraken-reader/src/lib.rs vendor/kraken-runtime/target/ps5/.kraken-reader-src/lib.rs
test "$(cat vendor/kraken-runtime/src/monkey_version.txt)" = 4.4-rc49.1-dual-ll
python3 scripts/check_rc491.py
python3 scripts/check_rendered_ui.py vendor/kraken-runtime/src/ui.html newui/monkey-kraken-home-uninstall-ready.html
work=$PWD
elf="build/monkey mount v4.4-rc49.1-dual-ll.elf"
verified="$out/NETWORK-SHA256SUMS"
for i in 0 1 2 3 4; do
  dir=ampr-network-runtime-05$i
  dst=vendor/kraken-runtime/vendor/banana-ampr-network-05$i
  if [[ $i == 2 ]]; then dir=ampr-network-runtime; dst=vendor/kraken-runtime/vendor/banana-ampr-network; fi
  if [[ $i == 3 ]]; then dir=ampr-053; fi
  (cd "$dir"; CARGO_HOME="$work/build/ampr-cargo" CARGO_TARGET_DIR="$out/host/$dir" cargo test --offline --locked --lib -p ampr-sys -p ampr-format -- --test-threads=1)
  docker run --rm --network none --user "$(id -u):$(id -g)" \
    -e HOME=/tmp -e CARGO_HOME=/cargo-cache -e CARGO_NET_OFFLINE=true -e CARGO_BUILD_JOBS=3 \
    -v "$work/$dir:/work" -v "$work/build/ampr-cargo:/cargo-cache" -w /work \
    sha256:d5070b96cfd9f3c0db11339b663b2ee031639b5c96e46b956b5d55c88dfd4a5e make verify OUT=out/split AMPR_MEM_REPORT=0 AMPR_GIT_REV=rc491dll
  file="$dir/out/split/libSceAmpr.sprx"
  grep -aFq "BNET connected AMPR 0.5.$i Network" "$file"
  if ! grep -aFq 'pipeline.dual_claim' "$dir/crates/ampr-sys/src/rt/pack/window_aio.rs" 2>/dev/null; then grep -aFq 'Dual USB unavailable' "$file"; fi
  if grep -aEq 'banana_lane|/app0/dual.map' "$file"; then echo "Unexpected dual reader $dir"; exit 1; fi
  mkdir -p "$dst"
  install -m 644 "$file" "$dst/libSceAmpr.sprx"
  sha256sum "$dst/libSceAmpr.sprx" >> "$verified"
done
sha256sum --strict -c "$verified"
find . -type f ! -path './build/*' ! -path '*/out/*' ! -name SHA256SUMS -print0 | sort -z | xargs -0 sha256sum > "$out/build-inputs.sha256"
sha256sum --quiet -c "$out/build-inputs.sha256"
cp "$out/build-inputs.sha256" SHA256SUMS
mkdir -p build/network-full
docker run --rm --network none --user "$(id -u):$(id -g)" \
 -e HOME=/tmp -e CARGO_HOME=/work/build/network-cargo -e CARGO_NET_OFFLINE=true \
 -e CARGO_BUILD_JOBS=3 -v "$PWD:/work" -w /work sha256:807e69f20166ac113cf1756432f5dcbdca36ee9249900a1641105d92a5a1d4b8 \
 bash /work/scripts/build_network_in_docker.sh
python3 - "$elf" <<'PY'
from pathlib import Path
import sys
data=Path(sys.argv[1]).read_bytes()
if not data.startswith(b'\x7fELF') or b'Dual ON' not in data:raise SystemExit('Dual ELF missing')
base=Path('vendor/kraken-runtime/vendor')
for i in range(5):
    folder='banana-ampr-network'+('' if i==2 else '-05'+str(i))
    normal='libSceAmpr'+('' if i==0 else '-0.5.'+str(i))+'.sprx'
    for p in (base/folder/'libSceAmpr.sprx',base/'ampr-emu-ng'/normal):
        blob=p.read_bytes()
        if len(blob)<100000 or blob not in data:raise SystemExit('Missing: '+str(p))
        if p.parent.name.startswith('banana-ampr-network'):
            if b'/app0/banana-ssd.lock\\x00' not in blob:
                raise SystemExit('Missing shared SSD ownership marker: '+str(p))
            if b'/app0/banana-ssd.shrink\x00' not in blob:
                raise SystemExit('Missing SSD shrink recovery marker: '+str(p))
        print('EMBEDDED',p)
PY
cp "$elf" "$out/"
cd "$out"
sha256sum "monkey mount v4.4-rc49.1-dual-ll.elf" | tee elf.sha256
echo "=== RC49.1 DUAL LL BUILD PASS ==="
echo "ELF: $out/monkey mount v4.4-rc49.1-dual-ll.elf"
sha256sum -c elf.sha256
printf '%s\n' "$out" > "$HOME/.monkey-dualll-release-build-latest"
echo "=== SHAZAM ==="
