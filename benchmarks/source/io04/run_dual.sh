#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
host=${1:-192.168.100.18}
bash build.sh
out=$(cat "$HOME/.monkey-io04-latest")
(cd "$out" && sha256sum -c SHA256SUMS)
python3 - "$host" "$out/before.txt" <<'PY'
from ftplib import FTP
import sys
from pathlib import Path
with FTP(timeout=15) as f:
    f.connect(sys.argv[1],2121)
    f.login()
    f.cwd("/data")
    Path(sys.argv[2]).write_text("\n".join(s.split("/")[-1] for s in f.nlst() if "monkey-io04-" in s))
PY
echo "Sending benchmark"
nc -N -w 15 "$host" 9021 < "$out/monkey-io.elf"
echo "Checking for new benchmark log"
python3 -u results.py "$host" "$out/before.txt"
