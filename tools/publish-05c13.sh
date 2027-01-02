#!/usr/bin/env bash
set -Eeuo pipefail
trap 'echo "05C13 STOP at line $LINENO" >&2' ERR
repo=tare74-netizen/Monkey-Mount
tag=v6.0.0-free-05c13
build=c0d5a23fd65e815488063c45eb83f6f10524cbaf
run=53296420563
cd "$(git rev-parse --show-toplevel)"
docs=$(git rev-parse HEAD)
test "$(git rev-parse HEAD^)" = "$build"
git diff --exit-code "$build" HEAD -- monkey-mount network-server packaging .github
test -z "$(git status --porcelain --untracked-files=no)"
gh auth status --hostname github.com
api="repos/$repo"
test "$(gh api "$api/actions/runs/$run" --jq .head_sha)" = "$build"
if [[ "$(gh api "$api/actions/runs/$run" --jq .status)" != completed ]]; then
  gh run watch "$run" -R "$repo" --exit-status
fi
test "$(gh api "$api/actions/runs/$run" --jq .conclusion)" = success
work=$(mktemp -d "$HOME/monkey-6-publish-XXXXXXXX")
echo "Stage $work"
mkdir "$work/out"
out="$work/out"
gh run download "$run" -R "$repo" -D "$work/download"
for platform in linux-amd64 linux-arm64 windows-x64 source; do
  (cd "$work/download/monkey-network-$platform" && sha256sum --strict -c SHA256SUMS)
done
src="$work/download/monkey-network-source"
test "$(cat "$src/SOURCE-COMMIT.txt")" = "$build"
cp "$src/MonkeyNetworkServer-source.tar.gz" "$out/"
win="$work/download/monkey-network-windows-x64"
for ext in Setup.exe Portable.zip; do
  cp "$win/MonkeyNetworkServer-Windows-x64-$ext" "$out/Monkey-Network-Server-6.0-05C13-Windows-x64-$ext"
done
cp "$work"/download/monkey-network-linux-*/monkey-network-server*6.0.0+05c13_*.deb "$out/"
test "$(find "$out" -name '*.deb' | wc -l)" = 3
for pkg in "$out"/*.deb; do test "$(dpkg-deb -f "$pkg" Version)" = 6.0.0+05c13; done
elf=Monkey-Mount-6.0-FREE-05C13.elf
RC491_LOCAL_WORKTREE=0 RC491_REF="$build" bash monkey-mount/scripts/build_rc491_wsl.sh "$HOME/monkey-backups/LAN-SSD-DEPS-H2xaYA" 2>&1 | tee "$work/elf.log"
dir=$(sed -n 's/^BUILD: //p' "$work/elf.log" | head -1)
test "$(cat "$dir/revision")" = "$build"
(cd "$dir" && sha256sum --strict -c elf.sha256)
install -m 644 "$dir/monkey mount v6.0-free-05C13.elf" "$out/$elf"
grep -aFq '6.0-free-05C13' "$out/$elf"
(cd "$out" && sha256sum *.elf *.deb *.exe *.zip *.tar.gz > SHA256SUMS && sha256sum --strict -c SHA256SUMS)
notes=docs/05C13.md
test "$(gh api "$api/contents/README.md?ref=main" --jq .sha)" = bb4cd274903e43c39300244826b10052bfb25bc6
if gh release view "$tag" -R "$repo" >/dev/null 2>&1; then
  echo 'Release exists. Refusing to replace assets.' >&2
  exit 1
fi
test -z "$(gh api "$api/git/matching-refs/tags/$tag" --jq '.[].ref')"
gh release create "$tag" "$out"/* -R "$repo" --target "$docs" --latest --title 'Monkey Mount 6.0 FREE + Monkey Network Server 6.0 (05C13)' --notes-file "$notes"
for delay in 1 2 4 8 16; do
  if [[ "$(gh api "$api/releases/latest" --jq .tag_name)" == "$tag" ]]; then break; fi
  sleep "$delay"
done
test "$(gh api "$api/releases/latest" --jq .tag_name)" = "$tag"
test "$(gh api "$api/commits/$tag" --jq .sha)" = "$docs"
gh release download "$tag" -R "$repo" -D "$work/verify"
diff -qr "$out" "$work/verify"
(cd "$work/verify" && sha256sum --strict -c SHA256SUMS)
python3 - <<'PY' | gh api --method PUT "$api/contents/README.md" --input - --jq .commit.html_url
import json,base64,pathlib
print(json.dumps(dict(branch="main",sha="bb4cd274903e43c39300244826b10052bfb25bc6",message="Show verified 6.0 FREE ELF and Network Server installers",content=base64.b64encode(pathlib.Path("README.md").read_bytes()).decode())))
PY
test "$(gh api "$api/contents/README.md?ref=main" --jq .sha)" = "$(git hash-object README.md)"
echo "=== KABOOM 6.0 05C13 LATEST PASS ==="
echo "=== SHAZAM ==="
