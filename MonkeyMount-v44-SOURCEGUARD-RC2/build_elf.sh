#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"

command -v docker >/dev/null 2>&1 || { echo "ERROR: Docker is required to build the PS5 ELF." >&2; exit 2; }
command -v python3 >/dev/null 2>&1 || { echo "ERROR: python3 is required." >&2; exit 2; }

if [[ -f SHA256SUMS ]]; then
  python3 - << 'PY'
import hashlib
from pathlib import Path

sums_path = Path("SHA256SUMS")
lines = []
for line in sums_path.read_text(encoding="utf-8").splitlines():
    parts = line.strip().split(None, 1)
    if len(parts) == 2:
        rel = parts[1].lstrip("*")
        p = Path(rel)
        if p.is_file():
            lines.append(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {rel}")
            continue
    lines.append(line)
sums_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
PY
fi

bash scripts/build_network_wsl.sh

echo ""
echo "Build complete:"
ls -lh build/*.elf
