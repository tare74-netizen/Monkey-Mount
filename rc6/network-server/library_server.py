#!/usr/bin/env python3
"""Read-only BNP2 library; expose only discovered packed game trees, not saves."""
import argparse, ipaddress, json, os, stat, threading
from pathlib import Path
from bnp2 import Storage,Server,MAX
DENY={'saves','save-backups','savedata','.git','__pycache__'}
def skip(name):return name.casefold() in DENY or name.startswith('.')
class Library(Storage):
    def __init__(self,root,budget,prefetch,depth):
        self.path=Path(root).absolute(); self.depth=depth; self.catalog_lock=threading.Lock();self.rows={}
        super().__init__(str(self.path),budget,prefetch); self.refresh()
    def refresh(self):
        rows={}
        def fail(exc): raise exc
        for folder,dirs,files in os.walk(self.path,followlinks=False,onerror=fail):
            p=Path(folder);level=len(p.relative_to(self.path).parts)
            dirs[:]=[d for d in dirs if not skip(d) and not (p/d).is_symlink()]
            if level>=self.depth:dirs[:]=[]
            if 'eboot.bin' not in files or not any(x in files for x in ('ampr_zstd.index','ampr_assets.index')) or not (p/'sce_sys/param.json').is_file():continue
            dirs[:]=[]
            for sub,ds,fs in os.walk(p,followlinks=False,onerror=fail):
                q=Path(sub);ds[:]=[d for d in ds if not skip(d) and not (q/d).is_symlink()]
                for name in fs:
                    if skip(name):continue
                    f=q/name;st=f.lstat()
                    if not stat.S_ISREG(st.st_mode):continue
                    rel=f.relative_to(self.path).as_posix()
                    if any('\\' in c or ':' in c or any(ord(x)<32 for x in c) for c in rel.split('/')):continue
                    rows[rel]=dict(path=rel,size=st.st_size,suffix=f.suffix.lower(),revision=": ".join(str(x) for x in self.identity(st)))
        blob=json.dumps(list(rows.values()),ensure_ascii=True,separators=(',',':')).encode()
        if len(blob)>MAX:raise OverflowError('catalog >4 MiB: choose a narrower export root')
        with self.catalog_lock:self.rows=rows
        return blob
    def list(self):return self.refresh()
    def open(self,path):
        with self.catalog_lock:
            if path not in self.rows:raise FileNotFoundError('not in game catalog')
        return super().open(path)
def main():
    p=argparse.ArgumentParser();p.add_argument('--root',required=True);p.add_argument('--bind',required=True);p.add_argument('--port',type=int,default=18773);p.add_argument('--allow',action='append',required=True);p.add_argument('--cache-mib',type=int,default=128);p.add_argument('--prefetch-mib',type=int,default=8);p.add_argument('--depth',type=int,default=5);a=p.parse_args()
    if not 0<=a.cache_mib<=4096 or not 0<=a.prefetch_mib<=32 or not 1<=a.depth<=10:p.error('cache/prefetch/depth out of range')
    ipaddress.IPv4Address(a.bind);allowed={str(ipaddress.IPv4Address(x)) for x in a.allow}
    storage=Library(a.root,a.cache_mib*1024**2,a.prefetch_mib*1024**2,a.depth)
    with Server((a.bind,a.port),storage,allowed) as srv:
        print(f'Banana Network read-only library {a.bind}:{a.port}, {len(storage.rows)} files',flush=True);srv.serve_forever()
if __name__=='__main__':main()
