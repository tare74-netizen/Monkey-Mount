#!/usr/bin/env python3
import json,os,socket,struct,sys
from pathlib import Path
host=os.getenv("BNP_HOST","192.168.100.13")
port=int(os.getenv("BNP_PORT","18773"))
mib=int(os.getenv("MIB","64"))
rounds=int(os.getenv("ROUNDS","1"))
if not 1<=mib<=8192 or not 1<=rounds<=3 or not 1<=port<=65535: raise SystemExit("Check settings")
socket.inet_pton(socket.AF_INET,host)
def request(s,op,name="",length=0):
    p=name.encode()
    s.sendall(struct.pack(">4sIIQII",b"BNP2",op,1,0,len(p),length)+p)
    def take(n):
        b=bytearray()
        while len(b)<n:
            part=s.recv(n-len(b))
            if not part: raise IOError("short reply")
            b.extend(part)
        return b
    magic,status,rid,_,n=struct.unpack(">4sIIQI",take(24))
    if magic!=b"BNP2" or status or rid!=1 or n>4194304 or (op==3 and n!=length): raise IOError("BNP2 response")
    return bytes(take(n))
catalog={}
try:
    with socket.create_connection((host,port),timeout=5) as s:
        for item in json.loads(request(s,1)):
            path=item["path"]
            if path.split("/")[-1]!="ampr_zstd.index" or len(path.encode())>1000: continue
            if any(k in ("",".","..") for k in path.split("/")) or "\x00" in path: continue
            root=path.rpartition("/")[0]
            if "BNP_ROOT" in os.environ and root!=os.environ["BNP_ROOT"]:continue
            h=request(s,3,path,128)
            if h[:8]==b"AMPRZPK1":catalog[root]=h
            if len(catalog)>=256:break
except (OSError,ValueError,TypeError,KeyError) as e:
    print("BNP2 discovery:",e,file=sys.stderr)
if not catalog and "BNP_ROOT" not in os.environ:
    root=Path(os.environ.get("SSD_ROOT","/mnt/f/homebrew-packed"))
    print("Local index fallback. Verify SSD_ROOT matches the BNP2 share:",root)
    for p in root.rglob("ampr_zstd.index"):
        name=p.parent.relative_to(root).as_posix()
        with p.open("rb") as f:h=f.read(128)
        if len(h)==128 and h[:8]==b"AMPRZPK1" and len(name.encode())<=1000:
            catalog["" if name=="." else name]=h
        if len(catalog)>=256:break
print("BNP2",host,port,"indices",len(catalog),"MiB",mib,"rounds",rounds)
if not catalog:print("WARNING: USB-only build")
def literal(b):return '"'+''.join('\\%03o'%x for x in b)+'"'
with open("settings.h","w") as f:
    print(f'#define HOST "{host}"\n#define PORT {port}\n#define LIMIT ({mib}ULL<<20)\n#define ROUNDS {rounds}\n#define CANDIDATES {len(catalog)}',file=f)
    print("static const struct {const char *path; unsigned char header[128];} candidates[]={",file=f)
    for path,h in catalog.items():print("{"+literal(path.encode())+",{"+",".join(map(str,h))+"}},",file=f)
    print("{0,{0}}};",file=f)
