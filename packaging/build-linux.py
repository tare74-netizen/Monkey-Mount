#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Build a native Ubuntu 24.04 release package from a verified Rust binary."""
import argparse
import hashlib
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
VERSION = "4.4.0~dev.rc49free"
ARCH = {"amd64": 62, "arm64": 183}


def put(src, dst, mode=0o644):
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(src, dst)
    dst.chmod(mode)


def verify_binary(path, arch):
    with path.open("rb") as f:
        header = f.read(64)
    if len(header) != 64 or header[:6] != b"\x7fELF\x02\x01" or struct.unpack_from("<H", header, 18)[0] != ARCH[arch]:
        raise ValueError(f"{path}: wrong ELF architecture for {arch}")


def build(binary, out, arch, desktop):
    if desktop and arch != "amd64":
        raise ValueError("Desktop distribution is x64 only")
    package = "monkey-network-server-desktop" if desktop else "monkey-network-server"
    other = "monkey-network-server" if desktop else "monkey-network-server-desktop"
    deps = "libc6 (>= 2.39), libgcc-s1, systemd"
    deps += ", curl, xdg-utils" if desktop else ", adduser, iproute2"
    target = out / f"{package}_{VERSION}_{arch}.deb"
    if target.exists():
        raise FileExistsError(target)
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        root.chmod(0o755)
        control = root / "DEBIAN"
        control.mkdir()
        (control / "control").write_text(
            f"Package: {package}\nVersion: {VERSION}\nArchitecture: {arch}\n"
            f"Maintainer: Monkey Incorporate\nSection: net\nPriority: optional\n"
            f"Depends: {deps}\nConflicts: {other}\n"
            "Description: Monkey Network Server (Rust development preview)\n"
            " Local DATA, CONTROL and browser management server.\n",
            encoding="utf-8",
        )
        put(binary, root / "usr/bin/monkey-network-server", 0o755)
        put(HERE / "default-config.json", root / "usr/share/monkey-network-server/default-config.json")
        put(REPO / "network-server/5.0.0-dev/COPYING", root / f"usr/share/doc/{package}/COPYING")
        put(HERE / "README.md", root / f"usr/share/doc/{package}/README.md")
        if desktop:
            put(HERE / "branding/monkey-network-server.png", root / "usr/share/icons/hicolor/256x256/apps/monkey-network-server.png")
            put(HERE / "linux/desktop-launch", root / "usr/bin/monkey-network-desktop", 0o755)
            put(HERE / "linux/monkey-network-server.desktop", root / "usr/share/applications/monkey-network-server.desktop")
            put(HERE / "linux/monkey-network-server-desktop.service", root / "usr/lib/systemd/user/monkey-network-server-desktop.service")
        else:
            put(HERE / "linux/monkey-network-server.service", root / "usr/lib/systemd/system/monkey-network-server.service")
            for script in ("postinst", "prerm", "postrm"):
                put(HERE / "linux" / script, control / script, 0o755)
        subprocess.run(["dpkg-deb", "--root-owner-group", "--build", str(root), str(target)], check=True)
    assert subprocess.check_output(["dpkg-deb", "-f", target, "Architecture"], text=True).strip() == arch
    assert subprocess.check_output(["dpkg-deb", "-f", target, "Package"], text=True).strip() == package
    return target


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--arch", choices=ARCH, required=True)
    args = parser.parse_args()
    verify_binary(args.binary, args.arch)
    args.out.mkdir(parents=True, exist_ok=True)
    outputs = [build(args.binary, args.out, args.arch, False)]
    if args.arch == "amd64":
        outputs.append(build(args.binary, args.out, args.arch, True))
    lines = []
    for path in outputs:
        with path.open("rb") as handle:
            lines.append(f"{hashlib.file_digest(handle, 'sha256').hexdigest()}  {path.name}\n")
    (args.out / "SHA256SUMS").write_text("".join(lines), encoding="utf-8")


if __name__ == "__main__":
    main()
