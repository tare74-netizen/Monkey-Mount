#!/usr/bin/env python3
"""Preserve checksum-verified Cargo registry sources and inspect license metadata.
Private audit only. Includes a conservative superset of locked dependencies.
"""
import hashlib
import pathlib
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
import urllib.request

ROOT = pathlib.Path.cwd()
CONSOLE = ROOT / "MonkeyMount-v44-SOURCEGUARD-RC2"
UPSTREAM = ROOT / "build/rc2-upstream-source-private"
DEST = ROOT / "build/rc2-dependencies-private"
LOCKS = [
    CONSOLE / "vendor/kraken-runtime/Cargo.lock",
    CONSOLE / "ampr-network-runtime/Cargo.lock",
    CONSOLE / "ampr-network-runtime-051/Cargo.lock",
]
CACHE = [
    CONSOLE / "build/network-cargo/registry/cache",
    CONSOLE / "ampr-network-runtime/out/cargo-home/registry/cache",
    CONSOLE / "ampr-network-runtime-051/out/cargo-home/registry/cache",
    pathlib.Path.home() / ".cargo/registry/cache",
]
def sha(p):
    with p.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()
def main():
    if not (ROOT / "SOURCE-SHA256SUMS").is_file() or DEST.exists():
        raise SystemExit("Expected original RC2 checkout and unused destination")
    subprocess.run(["sha256sum","-c","--strict","SHA256SUMS.txt"],cwd=UPSTREAM,check=True)
    records = {}
    other = []
    def add(data, label):
        for p in tomllib.loads(data.decode())["package"]:
            src = p.get("source","")
            if not src:
                continue
            if src != "registry+https://github.com/rust-lang/crates.io-index" or not p.get("checksum"):
                other.append((label,p["name"],p["version"],src))
                continue
            k = (p["name"],p["version"])
            record = records.setdefault(k,{"sha":p["checksum"],"from":[]})
            if record["sha"] != p["checksum"]:
                raise RuntimeError("Lockfile checksum conflict: " + str(k))
            record["from"].append(label)
    for lock in LOCKS:
        add(lock.read_bytes(),str(lock.relative_to(ROOT)))
    for version in ("0.5.0","0.5.1"):
        with tarfile.open(UPSTREAM / ("ampr-"+version+"-source.tar.gz")) as t:
            name = "ampr-"+version+"/Cargo.lock"
            f = t.extractfile(name)
            if f is None:
                raise RuntimeError("Missing upstream Cargo.lock: "+name)
            add(f.read(),name)
    with tempfile.TemporaryDirectory(prefix="rc2-deps-",dir=DEST.parent) as tmp:
        stage = pathlib.Path(tmp)/"stage"
        stage.mkdir()
        (stage/"crates").mkdir()
        (stage/"notices").mkdir()
        report = ["PRIVATE REVIEW — not approved for distribution","Conservative lockfile inventory; not proof of actual linkage.",""]
        for image, label in [("monkeyvd-kraken-ps5:latest","rust-console"),("ampr-emu-ng-ps5:latest","rust-ampr")]:
            try:
                raw = subprocess.check_output(["docker","run","--rm","--pull=never","--entrypoint","bash",image,"-c",'cat "$(rustc --print sysroot)/lib/rustlib/src/rust/library/Cargo.lock"'])
            except (subprocess.CalledProcessError,FileNotFoundError):
                report.append("OPEN: standard-library lockfile unavailable: "+image)
                continue
            (stage/(label+"-Cargo.lock")).write_bytes(raw)
            add(raw,label)
        for (name,version),record in sorted(records.items()):
            filename = name+"-"+version+".crate"
            print("Checking",filename,flush=True)
            dest = stage/"crates"/filename
            matches = [p for c in CACHE if c.is_dir() for p in c.glob("*/"+filename)]
            hit = next((p for p in matches if sha(p)==record["sha"]),None)
            if hit:
                shutil.copyfile(hit,dest)
            else:
                url = "https://static.crates.io/crates/"+name+"/"+filename
                with urllib.request.urlopen(url,timeout=60) as f, dest.open("wb") as w:
                    shutil.copyfileobj(f,w)
            if sha(dest)!=record["sha"]:
                raise RuntimeError("Registry checksum mismatch: "+filename)
            with tarfile.open(dest,"r:gz") as t:
                prefix = name+"-"+version+"/"
                info = t.extractfile(prefix+"Cargo.toml")
                pkg = tomllib.loads(info.read().decode()).get("package",{})
                report.append(filename+" | "+str(pkg.get("license") or pkg.get("license-file") or "REVIEW REQUIRED")+" | "+record["sha"])
                report.append("  locks: "+", ".join(sorted(set(record["from"]))))
                n=0
                for m in t.getmembers():
                    b=pathlib.PurePosixPath(m.name)
                    if m.isfile() and any(x in b.name.lower() for x in ("license","licence","copying","copyright","notice")):
                        if not m.name.startswith(prefix) or ".." in b.parts:
                            raise RuntimeError("Unsafe notice path")
                        rel=pathlib.PurePosixPath(m.name[len(prefix):])
                        out=stage/"notices"/(name+"-"+version)/rel
                        out.parent.mkdir(parents=True,exist_ok=True)
                        out.write_bytes(t.extractfile(m).read())
                        n+=1
                if not n:
                    report.append("  OPEN: no named notice files")
                report.append("  notice files: "+str(n))
        for row in other:
            report.append("OPEN: non-registry dependency: "+repr(row))
        report.append("OPEN: exact linked SDK, Rust/std, Go and GTK notices, proprietary build prerequisites, and complete corresponding source remain subject to review.")
        (stage/"DEPENDENCY-REVIEW.txt").write_text("\n".join(report)+"\n",encoding="utf-8")
        files=sorted(p for p in stage.rglob("*") if p.is_file())
        (stage/"SHA256SUMS.txt").write_text("".join(sha(p)+"  "+p.relative_to(stage).as_posix()+"\n" for p in files),encoding="utf-8")
        stage.rename(DEST)
    print("Private dependency review:",DEST)
    print("No files published; no executable changed.")
if __name__=="__main__":
    main()
