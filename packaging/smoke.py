#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Run the packaged Rust binary against a temporary local config."""
import argparse
import json
from pathlib import Path
import socket
import subprocess
import tempfile
import time
from urllib.request import urlopen


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    version = subprocess.check_output([binary, "--version"], text=True).strip()
    if "v4.4-dev-rc49free (Rust)" not in version:
        raise RuntimeError(f"Unexpected version: {version}")
    ports = (18773, 18774, 18775)
    for port in ports:
        with socket.socket() as test:
            test.settimeout(0.2)
            if test.connect_ex(("127.0.0.1", port)) == 0:
                raise RuntimeError(f"Port {port} is already occupied")
    settings = json.loads((Path(__file__).parent / "default-config.json").read_text())
    settings.update(control_enabled=True, telemetry_mode="deep_learn")
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        config = root / "monkey-server.json"
        config.write_text(json.dumps(settings), encoding="utf-8")
        with (root / "stdout.log").open("w+b") as output:
            process = subprocess.Popen([binary, "--config", config], cwd=root,
                                       stdout=output, stderr=subprocess.STDOUT)
            try:
                end = time.monotonic() + 45
                while time.monotonic() < end:
                    if process.poll() is not None:
                        raise RuntimeError(f"Rust process exited: {process.returncode}")
                    try:
                        for port in ports:
                            with socket.create_connection(("127.0.0.1", port), timeout=1):
                                pass
                        with urlopen("http://127.0.0.1:18774/api/state", timeout=2) as reply:
                            document = json.load(reply)
                            if reply.status != 200 or not isinstance(document, dict):
                                raise RuntimeError("Management response is not a JSON object")
                        break
                    except OSError:
                        time.sleep(0.25)
                else:
                    raise RuntimeError("DATA/MANAGEMENT/CONTROL readiness timed out")
                assert process.poll() is None
                print(f"{version}: all three local ports and management API PASS")
            finally:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=15)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait(timeout=10)
                output.seek(0)
                print(output.read().decode("utf-8", errors="replace"))


if __name__ == "__main__":
    main()
