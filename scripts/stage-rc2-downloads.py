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
import stat

P = pathlib.Path

def cmd(root, *args):
    return subprocess.check_output(args, cwd=root, text=True).strip()

def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()

def verify(root, *args):
    subprocess.run(args, cwd=root, check=True)

def archive(target, files):
    def mode(name):
        return 0o755 if name.endswith((".elf", ".exe")) or name.startswith("monkey-network-linux-") or name == "monkey-network-desktop" else 0o644
    if target.suffix == ".zip":
        with zipfile.ZipFile(target, "x", zipfile.ZIP_DEFLATED) as z:
            for src, name in files:
                entry = zipfile.ZipInfo(name)
                entry.create_system = 3
                entry.external_attr = (stat.S_IFREG | mode(name)) << 16
                entry.compress_type = zipfile.ZIP_DEFLATED
                z.writestr(entry, src.read_bytes())
    else:
        with tarfile.open(target, "x:gz") as t:
            for src, name in files:
                entry = t.gettarinfo(str(src), arcname=name)
                entry.uid = entry.gid = 0
                entry.uname = entry.gname = ""
                entry.mode = mode(name)
                entry.mtime = 0
                entry.pax_headers = {}
                with src.open("rb") as f:
                    t.addfile(entry, f)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", required=True, type=P)
    parser.add_argument("--build-id", required=True)
    parser.add_argument("--include-gtk", action="store_true")
    parser.add_argument("--go-license", required=True, type=P, help="Exact upstream Go 1.24.13 LICENSE")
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
    go_license = args.go_license.resolve()
    if cmd(root, "git", "hash-object", "--no-filters", str(go_license)) != "2a7cf70da6e498df9c11ab6a5eaa2ddd7af34da4":
        raise SystemExit("Go 1.24.13 license blob mismatch")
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
        if "go1.24.13" not in info.splitlines()[0] or f"vcs.revision={revision}" not in info or "vcs.modified=false" not in info or "-trimpath=true" not in info:
            raise SystemExit(f"Unexpected build provenance or missing -trimpath: {filename}")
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
            (go_license, "GO-1.24.13-LICENSE.txt"),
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
