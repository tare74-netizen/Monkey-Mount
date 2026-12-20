#!/usr/bin/env bash
# Run from the rally branch checkout, with the prepared Fixed build as input.
set -Eeuo pipefail
root=$(git rev-parse --show-toplevel)
cd "$root"
old=$(realpath -e "${1:-$(cat "$HOME/monkey-backups/rc49-fixed-latest.txt")}")
[[ "$old" == "$HOME"/monkey-backups/rc49-fixed-* ]]
git diff --exit-code
git diff --cached --exit-code
out=$(mktemp -d "$HOME/monkey-backups/rc49-rally-XXXXXXXX")
echo "BUILD: $out"
exec > >(tee "$out/rally.log") 2>&1
trap 'echo "STOP $LINENO | $out/rally.log"' ERR
git rev-parse HEAD | tee "$out/revision"
git archive HEAD rc6 | tar -x -C "$out"
cd "$out/rc6"
echo "96f280fee2880d1f2802f510f7a7ba6a0e34ef1e29efa8ec993746774778b5e1  $old/build-reference.sh" | sha256sum -c -
mkdir -p build
for cache in ampr-cargo network-cargo; do
    cp -a --reflink=auto "$old/rc6/build/$cache" build/
done
for d in ampr-network-runtime-050 ampr-network-runtime-051 ampr-network-runtime ampr-053 ampr-network-runtime-054; do
    for f in ps5/target/x86_64-ps5-freebsd.json ps5/prx/prx.script; do
        install -D -m644 "$old/rc6/$d/$f" "$d/$f"
    done
done
f=vendor/kraken-runtime/vendor/ampr-emu-ng/libSceAmpr-0.5.4.sprx
install -D -m644 "$old/rc6/$f" "$f"
echo "61ad78cf0bcb8baa5f64d356139b501e696818dcf58dcd64828d0b1b2c753e15  $f" | sha256sum -c -
echo "842e4cc51b43dfd3c2635ef1e8bc3c2e95a9332842108c8ed0485c2652c4ddde  kraken-reader/src/lib.rs" | sha256sum -c -
install -D -m644 kraken-reader/src/lib.rs vendor/kraken-runtime/target/ps5/.kraken-reader-src/lib.rs
python3 scripts/check_fixed_dual.py
# Run the actual host queue tests serially (they share test-only counters).
for d in ampr-network-runtime-050 ampr-network-runtime-051 ampr-network-runtime ampr-053 ampr-network-runtime-054; do
    (cd "$d"; CARGO_HOME="$out/rc6/build/ampr-cargo" CARGO_TARGET_DIR="$out/host/$d" cargo test --offline --locked -p ampr-sys --lib pread_pool::tests -- --test-threads=1) | tee "$out/$d.tests"
    grep -Fq 'fixed_lane_skips_older_usb_and_never_steals_it ... ok' "$out/$d.tests"
    grep -Fq 'dynamic_claim_release_and_fixed_isolation ... ok' "$out/$d.tests"
done
touch "$out/queue-tests-ok"
git -C "$root" diff --name-only --diff-filter=AM ab0383f31206ddb84a7f91c31845f56193a859d9 HEAD -- rc6 > "$out/changed"
python3 - "$old/build-reference.sh" "$out" <<'PY'
from pathlib import Path
import sys, hashlib
out=Path(sys.argv[2])
s=Path(sys.argv[1]).read_text()
s=s.replace('rc49-shared-*','rc49-rally-*').replace('out/shared49','out/rally49').replace('rc49que','rc49ral')
s=s.replace("""grep -q '^=== RC49 HOST PASS ===' "$out/verification.log" """.strip(),'test -f "$out/queue-tests-ok"')
s=s.replace("b'Load balancing' not in data","any(x not in data for x in (b'Dual Dynamic',b'Dual Fixed Map',b'RALLY / I/O',b'io-meter'))")
s=s.replace('grep -aFq banana_lane "$file"','grep -aFq banana_lane "$file"\n  if grep -aFq /app0/dual.map "$file"; then echo "Stale Fixed module: $file"; exit 1; fi')
s=s.replace('rc49-shared-test.elf','rc49-rally-test.elf').replace('SHARED QUEUE BUILD','RALLY BUILD')
(out/'build-rally.sh').write_text(s)
paths={Path(x).relative_to('rc6') for x in (out/'changed').read_text().splitlines()}
paths.add(Path('newui/monkey-kraken-home-uninstall-ready.html'))
manifest=Path('SHA256SUMS')
lines=[x for x in manifest.read_text().splitlines() if Path(x[66:]) not in paths]
for p in sorted(paths):
    lines.append(hashlib.sha256(p.read_bytes()).hexdigest()+'  ./'+str(p))
manifest.write_text('\n'.join(lines)+'\n')
PY
bash "$out/build-rally.sh" "$out"
(cd "$out"; sha256sum -c elf.sha256)
if grep -aFq /app0/dual.map "$out/rc49-rally-test.elf"; then
    echo "Stale Fixed module in ELF"; exit 1
fi
echo "ELF: $out/rc49-rally-test.elf"
