#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
tree=$PWD
work=${1:-"$HOME/monkey-backups/rc49-dual-04b-20261220-002230/rc6"}
verified="$HOME/monkey-backups/rc49-dual-05c-20261220-003358/NETWORK-SHA256SUMS"
out=$(mktemp -d "$HOME/monkey-backups/rc49-04d-XXXXXXXX")
echo "Build report: $out"
exec > >(tee "$out/verification.log") 2>&1
cd "$work"
src=vendor/kraken-runtime/src
preview=newui/monkey-kraken-home-uninstall-ready.html
elf="build/monkey mount v4.4-rc9.elf"
test "$(cat "$src/monkey_version.txt")" = 4.4-rc9
sha256sum --strict -c "$verified"
for f in network.rs network_launch.rs; do
  cmp "$src/$f" "$tree/$src/$f"
done
test -d build/network-cargo
docker image inspect monkeyvd-kraken-ps5:latest --format '{{.Id}}'
python3 scripts/check_rendered_ui.py "$tree/$src/ui.html" "$tree/$preview"
grep -q RC49_OVERRIDE_04D "$tree/$src/ui.html"
cp --parents "$src/ui.html" "$preview" SHA256SUMS "$out/"
if [[ -f "$elf" ]]; then cp -a "$elf" "$out/previous.elf"; fi
# Stop if the build copy has independent UI edits.
if ! cmp -s "$tree/$src/ui.html" "$src/ui.html"; then
  git -C "$tree" show "3769dd9f5754c95975482d2a7fd6a3d917fb6426:rc6/$src/ui.html" > "$out/base.html"
  cmp "$out/base.html" "$src/ui.html"
fi
cp "$tree/$src/ui.html" "$src/ui.html"
cp "$tree/$preview" "$preview"
python3 - "$tree" "$verified" <<'PY'
from pathlib import Path
import sys,hashlib
tree=Path(sys.argv[1])
m=Path('SHA256SUMS')
paths={Path('vendor/kraken-runtime/src')/n for n in ['ui.html','network.rs','network_launch.rs']}
paths.add(Path('newui/monkey-kraken-home-uninstall-ready.html'))
for d in ['ampr-network-runtime','ampr-network-runtime-050','ampr-network-runtime-051','ampr-053','ampr-network-runtime-054']:
    paths.add(Path(d)/'crates/ampr-sys/src/rt/banana_network/mod.rs')
for n in ['crates/ampr-format/src/banana_wire.rs','crates/ampr-format/src/lib.rs','crates/ampr-sys/src/rt/banana_network/conn.rs','crates/ampr-sys/src/rt/exports.rs','crates/ampr-sys/src/rt/mod.rs','crates/ampr-sys/src/rt/pack/window_aio.rs','tools/generate_payload_exports.py']:
    paths.add(Path('ampr-053')/n)
for line in Path(sys.argv[2]).read_text().splitlines():
    paths.add(Path(line.split(maxsplit=1)[1]))
lines=[line for line in m.read_text().splitlines() if Path(line[66:]) not in paths]
for p in sorted(paths):
    data=p.read_bytes()
    if data!=(tree/p).read_bytes():raise SystemExit('Git/build mismatch: '+str(p))
    lines.append(hashlib.sha256(data).hexdigest()+'  ./'+str(p))
m.write_text('\n'.join(lines)+'\n')
PY
sha256sum --quiet -c SHA256SUMS
cp SHA256SUMS "$out/build-inputs.sha256"
mkdir -p build/network-full
docker run --rm --network none --user "$(id -u):$(id -g)" \
 -e HOME=/tmp -e CARGO_HOME=/work/build/network-cargo -e CARGO_NET_OFFLINE=true \
 -e CARGO_BUILD_JOBS=3 -v "$PWD:/work" -w /work monkeyvd-kraken-ps5:latest \
 bash /work/scripts/build_network_in_docker.sh
python3 - "$elf" <<'PY'
from pathlib import Path
import sys
data=Path(sys.argv[1]).read_bytes()
if not data.startswith(b'\x7fELF') or b'RC49_OVERRIDE_04D' not in data:raise SystemExit('Override ELF missing')
base=Path('vendor/kraken-runtime/vendor')
for i in range(5):
    folder='banana-ampr-network'+('' if i==2 else '-05'+str(i))
    normal='libSceAmpr'+('' if i==0 else '-0.5.'+str(i))+'.sprx'
    for p in (base/folder/'libSceAmpr.sprx',base/'ampr-emu-ng'/normal):
        blob=p.read_bytes()
        if len(blob)<100000 or blob not in data:raise SystemExit('Missing: '+str(p))
        print('EMBEDDED',p)
PY
cp "$elf" "$out/"
cd "$out"
sha256sum "monkey mount v4.4-rc9.elf" | tee elf.sha256
echo "=== RC49-04D BUILD PASS ==="
echo "ELF: $out/monkey mount v4.4-rc9.elf"
echo "=== SHAZAM ==="
