#!/usr/bin/env python3
"""Stage private RC2 download candidates; does not build, deploy or publish."""
import argparse
import hashlib
import pathlib
import shutil
import subprocess
import tarfile
import tempfile
import zipfile

P = pathlib.Path

def cmd(root, *args):
    return subprocess.check_output(args, cwd=root, text=True).strip()

def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()

def verify(root, *args):
    subprocess.run(args, cwd=root, check=True)

def archive(target, files):
    if target.suffix == ".zip":
        with zipfile.ZipFile(target, "x", zipfile.ZIP_DEFLATED) as z:
            for src, name in files:
                z.write(src, name)
    else:
        with tarfile.open(target, "x:gz") as t:
            for src, name in files:
                t.add(src, arcname=name, recursive=False)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", required=True, type=P)
    parser.add_argument("--build-id", required=True)
    parser.add_argument("--include-gtk", action="store_true")
    args = parser.parse_args()
    root = args.root.resolve()
    console = root / "MonkeyMount-v44-SOURCEGUARD-RC2"
    server = root / "Monkey-Network-Server-v1.2.0"
    elf = console / "build/monkey mount v4.4-sourceguard-rc2.elf"
    out = root / "build/rc2-downloads-private"
    if out.exists():
        raise SystemExit(f"Refusing to overwrite {out}; move existing staging directory first.")
    if P(cmd(root, "git", "rev-parse", "--show-toplevel")).resolve() != root:
        raise SystemExit("Expected repository root")
    if cmd(root, "git", "status", "--porcelain", "--untracked-files=no"):
        raise SystemExit("Tracked changes detected; retain the exact build checkout.")
    revision = cmd(root, "git", "rev-parse", "HEAD")
    verify(root, "sha256sum", "-c", "--quiet", "SOURCE-SHA256SUMS")
    manifest = digest(console / "SHA256SUMS")
    if not args.build_id.endswith("-" + manifest[:12]):
        raise SystemExit("Build ID and console source manifest do not match")
    if args.build_id.encode() not in elf.read_bytes():
        raise SystemExit("Expected build ID not found in ELF")
    verify(console, "sha256sum", "-c", "--strict", elf.relative_to(console).as_posix() + ".sha256")
    targets = [
        ("MonkeyNetworkServer.exe", "Monkey-Network-Server-v1.2.0-Windows-x64.zip", "windows/amd64"),
        ("monkey-network-linux-x64", "Monkey-Network-Server-v1.2.0-Linux-x64.tar.gz", "linux/amd64"),
        ("monkey-network-linux-arm64", "Monkey-Network-Server-v1.2.0-Linux-ARM64.tar.gz", "linux/arm64"),
    ]
    if args.include_gtk:
        targets.append(("monkey-network-desktop", "Monkey-Network-Server-v1.2.0-Linux-Desktop-x64.tar.gz", "linux/amd64"))
    go_info = {}
    for filename, _, platform in targets:
        p = root / "build/server" / filename
        if not p.is_file() or not p.stat().st_size:
            raise SystemExit(f"Missing build output: {p}")
        info = cmd(root, "go", "version", "-m", str(p))
        osname, arch = platform.split("/")
        if f"GOOS={osname}" not in info or f"GOARCH={arch}" not in info:
            raise SystemExit(f"Unexpected platform: {filename}")
        go_info[filename] = filename + ": " + info.splitlines()[0].rsplit(": ", 1)[-1] + "\n" + "\n".join(info.splitlines()[1:])
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="rc2-stage-", dir=out.parent) as tmp:
        stage = P(tmp) / "downloads"
        stage.mkdir()
        provenance = stage / "BUILD-PROVENANCE.txt"
        provenance.write_text(
            "PRIVATE REVIEW CANDIDATES - NOT APPROVED FOR DISTRIBUTION\n"
            f"Checkout revision: {revision}\nConsole build ID: {args.build_id}\n"
            f"Console manifest SHA256: {manifest}\n"
            f"Source manifest SHA256: {digest(root / 'SOURCE-SHA256SUMS')}\n"
            "Checkout verification is not proof of bit-for-bit reproducibility.\n"
            "Hardware checks and complete corresponding source/licensing audit remain pending.\n\n"
            + "\n\n".join(go_info.values()) + "\n", encoding="utf-8")
        raw = stage / "Monkey-Mount-v4.4-RC2.elf"
        shutil.copy2(elf, raw)
        common = [(provenance, provenance.name)]
        ps5_docs = common + [
            (console / "COPYING", "COPYING"),
            (console / "LICENSE", "LICENSE"),
            (console / "CREDITS-EN.md", "CREDITS-EN.md"),
            (root / "licenses/KRAKEN-THIRD-PARTY-NOTICES.txt", "KRAKEN-THIRD-PARTY-NOTICES.txt"),
            (root / "docs/USAGE.md", "USAGE.md"),
        ]
        archive(stage / "Monkey-Mount-v4.4-RC2-PS5.zip", [(raw, raw.name)] + ps5_docs)
        server_docs = common + [
            (server / "COPYING", "COPYING"),
            (root / "GO-RUNTIME-LICENSE-REFERENCE.txt", "GO-RUNTIME-LICENSE-REFERENCE.txt"),
            (root / "docs/SERVER.md", "SERVER.md"),
            (root / "docs/CREDITS.md", "CREDITS.md"),
        ]
        for filename, asset, platform in targets:
            binary = root / "build/server" / filename
            docs = list(server_docs)
            if platform.startswith("linux/"):
                sub = "linux-arm64" if platform.endswith("arm64") else "linux-x64"
                docs.append((server / sub / "monkey-network.service.example", "monkey-network.service.example"))
            archive(stage / asset, [(binary, filename)] + docs)
        # Exact checkout snapshot for private inspection, not a final corresponding-source bundle.
        source = stage / "Monkey-Mount-v4.4-RC2-source-review.tar.gz"
        verify(root, "git", "archive", "--format=tar.gz", "--prefix=Monkey-Mount-v4.4-RC2/", "-o", str(source), revision)
        sums = stage / "SHA256SUMS.txt"
        sums.write_text("".join(f"{digest(p)}  {p.name}\n" for p in sorted(stage.iterdir())), encoding="utf-8")
        verify(stage, "sha256sum", "-c", "--strict", sums.name)
        stage.rename(out)
    print(f"Private download candidates: {out}")
    print("No files uploaded or published. Do not distribute until release gates pass.")

if __name__ == "__main__":
    main()
