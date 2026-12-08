#!/usr/bin/env python3
"""Collect pinned upstream source snapshots for private licensing review, not publication."""
import hashlib
import pathlib
import subprocess
import tempfile

ROOT = pathlib.Path.cwd()
SOURCES = [
    ("ampr-0.5.0", "quer3q/ampr-emu-ng", "d20210e224871864bee0888193c7c1062890639c"),
    ("ampr-0.5.1", "quer3q/ampr-emu-ng", "e1789c11bf36c2f4e9b67c5452935c1816674a2c"),
    ("playgo-0.6", "drakmor/pgo_stub", "c95dec77756342fc150d4aec76bcf1d48c913b2b"),
    ("dlc-0.3", "drakmor/dlc_emu", "43ae9aa406214d04cbb54c409e712ceb64f1f867"),
    ("sdk-0.43", "ps5-payload-dev/sdk", "d9c9519116944a7f1c22d262012c53b80b3520b7"),
    ("sdk-0.45", "ps5-payload-dev/sdk", "a7685ce8e97ce1f8a4f38253a41d54241c9124f1"),
]
def run(*args, cwd=None):
    subprocess.run(args, cwd=cwd, check=True)
def get(*args, cwd=None):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()
def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()
def main():
    if not (ROOT / "SOURCE-SHA256SUMS").is_file():
        raise SystemExit("Run from the original RC2 checkout root")
    out = ROOT / "build" / "rc2-upstream-source-private"
    if out.exists():
        raise SystemExit("Refusing to overwrite existing upstream review directory")
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="rc2-source-", dir=out.parent) as tmp:
        base = pathlib.Path(tmp)
        stage = base / "snapshots"
        stage.mkdir()
        report = ["PRIVATE SOURCE REVIEW - NOT APPROVED FOR DISTRIBUTION", ""]
        for name, repo, commit in SOURCES:
            print("Collecting", name, commit, flush=True)
            work = base / name
            work.mkdir()
            url = "https://github.com/" + repo + ".git"
            run("git", "init", "-q", cwd=work)
            run("git", "fetch", "--depth=1", "--no-tags", url, commit, cwd=work)
            actual = get("git", "rev-parse", "FETCH_HEAD", cwd=work)
            if actual != commit:
                raise SystemExit("Commit mismatch: " + name)
            archive = stage / (name + "-source.tar.gz")
            run("git", "archive", "--format=tar.gz", "--prefix=" + name + "/", "-o", str(archive), commit, cwd=work)
            tree = get("git", "ls-tree", "-r", commit, cwd=work).splitlines()
            report.extend([name + " " + commit, "Source: " + url, "Archive SHA256: " + sha(archive)])
            for entry in tree:
                meta, path = entry.split("\t", 1)
                low = path.lower()
                if meta.startswith("160000 ") or low.endswith((".dll",".lib",".a",".sprx",".prx",".elf",".exe",".zip",".7z",".pkg",".so")):
                    report.append("Review tracked binary/archive or submodule: " + entry)
                if any(x in low.split("/")[-1] for x in ("license","copying","notice","copyright")):
                    report.append("Notice: " + path)
            report.append("")
        (stage / "UPSTREAM-SOURCE-REVIEW.txt").write_text("\n".join(report) + "\n", encoding="utf-8")
        files = sorted(stage.iterdir())
        (stage / "SHA256SUMS.txt").write_text("".join(sha(p) + "  " + p.name + "\n" for p in files), encoding="utf-8")
        run("sha256sum", "-c", "--strict", "SHA256SUMS.txt", cwd=stage)
        stage.rename(out)
    print("Private upstream review snapshots:", out)
    print("No files published. Review tracked binaries, submodules, build dependencies and notices before redistribution.")
if __name__ == "__main__":
    main()
