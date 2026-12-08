#!/usr/bin/env python3
"""Stage a private source-and-notice review bundle. No publication or build changes."""
import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile

def run(root, *args, **kwargs):
    return subprocess.run(args, cwd=root, check=True, **kwargs)

def get(root, *args):
    return subprocess.check_output(args, cwd=root, text=True).strip()

def digest(p):
    with p.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()

def normalize(info):
    info.uid = info.gid = 0
    info.uname = info.gname = ""
    info.mtime = 0
    info.pax_headers = {}
    if info.isdir():
        info.mode = 0o755
    elif info.isfile():
        info.mode = 0o755 if info.mode & 0o111 else 0o644
    return info

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--review-ref", default="FETCH_HEAD")
    args = parser.parse_args()
    root = Path.cwd().resolve()
    build = root / "build"
    out = build / "Monkey-Mount-v4.4-RC2-private-source-audit.tar.gz"
    sidecar = out.with_suffix(out.suffix + ".sha256")
    if out.exists() or sidecar.exists():
        raise SystemExit("Refusing to overwrite an existing audit bundle.")
    expected = "a522a390ad31b2e543a9a770e461517b55eb079c"
    if get(root,"git","rev-parse","HEAD") != expected:
        raise SystemExit("Use the unchanged original RC2 build checkout.")
    revision = get(root,"git","rev-parse",args.review_ref)
    run(root,"sha256sum","-c","--quiet","SOURCE-SHA256SUMS")
    upstream = build / "rc2-upstream-source-private"
    deps = build / "rc2-dependencies-private"
    for folder in (upstream,deps):
        run(folder,"sha256sum","-c","--quiet","--strict","SHA256SUMS.txt")
    source = build / "rc2-downloads-private/Monkey-Mount-v4.4-RC2-source-review.tar.gz"
    if digest(source) != "d69fb4fb8083c8e0df505cd8f4cafc473da6eb7dac35d2000af5509ac3991a9d":
        raise SystemExit("Original source-review archive mismatch.")
    with tempfile.TemporaryDirectory(prefix="rc2-source-audit-",dir=build) as temp:
        stage = Path(temp)/"bundle"
        stage.mkdir()
        shutil.copy2(source,stage/source.name)
        for folder,name in ((upstream,"upstream-source"),(deps,"cargo-registry")):
            shutil.copytree(folder,stage/name,symlinks=True)
        run(root,"git","archive","--format=tar.gz","--prefix=review/",
            "-o",str(stage/"release-review-notices.tar.gz"),revision,
            "licenses","docs/UPSTREAM-REVISIONS.md","docs/RUNTIME-PROVENANCE.md",
            "docs/RC2-DISTRIBUTION-AUDIT.md","docs/BUILD.md","docs/CREDITS.md")
        lines = [
            "PRIVATE SOURCE AUDIT — NOT A PUBLIC CORRESPONDING-SOURCE RELEASE",
            "Build checkout: "+expected,
            "Review documentation revision: "+revision,
            "The original source archive and six upstream source archives are preserved.",
            "The registry collection includes a conservative superset of locked dependencies.",
            "Rust standard-library sources are captured from the local build images.",
            "Go sources are captured from the installed toolchain.",
            "No proprietary SDK archive or console firmware is intentionally added.",
            "Completeness, dependency notices, artwork and redistribution approval remain under review.",
            ""
        ]
        for label,image,version in (
            ("rust-console","monkeyvd-kraken-ps5:latest","1.99.0"),
            ("rust-ampr","ampr-emu-ng-ps5:latest","1.100.0"),
        ):
            image_id = get(root,"docker","image","inspect","--format={{.Id}}",image)
            command = ["docker","run","--rm","--network","none","--pull=never",
                       "--entrypoint","bash",image_id]
            actual = get(root,*command,"-c","rustc --version --verbose")
            if not actual.startswith("rustc "+version+" "):
                raise SystemExit("Unexpected Rust image toolchain: "+label)
            print("Collecting",label,flush=True)
            lines.extend([label+" image: "+image_id,actual,""])
            with (stage/(label+"-library-source.tar.gz")).open("wb") as f:
                run(root,*command,"-c",
                    'set -e; p="$(rustc --print sysroot)/lib/rustlib/src/rust"; test -d "$p/library"; tar --sort=name --owner=0 --group=0 --numeric-owner --mtime=@0 -C "$p" -czf - library',
                    stdout=f)
        gov = get(root,"go","version")
        if not gov.startswith("go version go1.24.13 "):
            raise SystemExit("Expected Go 1.24.13")
        goroot = Path(get(root,"go","env","GOROOT"))
        gosrc = (goroot/"src").resolve(strict=True)
        print("Collecting Go toolchain sources",flush=True)
        with tarfile.open(stage/"go-1.24.13-installed-source.tar.gz","w:gz") as t:
            t.add(gosrc,arcname="src",filter=normalize)
        lines.extend([gov,"","Private review only. Do not distribute this unreviewed archive."])
        (stage/"SOURCE-AUDIT-README.txt").write_text("\n".join(lines)+"\n",encoding="utf-8")
        files = sorted(p for p in stage.rglob("*") if p.is_file() and not p.is_symlink())
        (stage/"SHA256SUMS.txt").write_text("".join(
            digest(p)+"  "+p.relative_to(stage).as_posix()+"\n" for p in files),encoding="utf-8")
        run(stage,"sha256sum","-c","--quiet","--strict","SHA256SUMS.txt")
        bundle = Path(temp)/out.name
        with tarfile.open(bundle,"w:gz") as t:
            t.add(stage,arcname="Monkey-Mount-RC2-private-source-audit",filter=normalize)
        checksum = digest(bundle)
        bundle.rename(out)
        sidecar.write_text(checksum+"  "+out.name+"\n",encoding="utf-8")
    print("Private audit bundle:",out)
    print("SHA256:",checksum)
    print("No files uploaded or published. Original binaries unchanged.")

if __name__ == "__main__":
    main()
