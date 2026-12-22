from analyze import report,replay
assert replay([(1000000,5000000),(1000000,35000000),(1000000,66000000)],100)==(5,41,21,1)
assert replay([(100,100),(200,50)],100)==(.0001,0,0,0)
assert replay([(1000000,0),(1000000,30000000)],100)==(0,20,20,0)
assert replay([(1000000,0),(1000000,30000001)],100)[3]==1
assert replay([(1,21000000)],100)==(21,0,0,0)
print("PASS ordered replay, exact threshold, out-of-order and startup")
import tempfile,subprocess,threading,socketserver,struct,json,zlib,os,csv
from pathlib import Path
def put(buf,at,fmt,*v):struct.pack_into("<"+fmt,buf,at,*v)
def fixture(root):
    root.mkdir(parents=True)
    data=b"".join(bytes([i%256])*4096 for i in range(25000))
    v=bytearray(64)
    put(v,0,"8sIIII16sQ",b"AMPRZDT1",1,64,0,1,b"A"*16,len(data))
    put(v,60,"I",zlib.crc32(v))
    (root/"ampr_zstd-000.pak").write_bytes(v+data)
    h=bytearray(128)
    put(h,0,"8sIIBB2xI16s8Q",b"AMPRZPK1",1,128,18,5,1,b"A"*16,1,25000,128,160,200160,200168,1,25000*262144)
    body=bytes(32)+b"".join(struct.pack("<Q",64+i*4096+(4095<<44)+(1<<62)) for i in range(25000))+struct.pack("<Q",len(v+data))+b"x"
    put(h,112,"II",zlib.crc32(body),zlib.crc32(h))
    (root/"ampr_zstd.index").write_bytes(h+body)
class Server(socketserver.ThreadingTCPServer):
    request_queue_size=32
class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        while True:
            msg=self.rfile.read(28)
            if not msg:return
            magic,op,id,off,n,k=struct.unpack(">4sIIQII",msg)
            assert magic==b"BNP2"
            path=self.rfile.read(n).decode()
            if op==1:
                b=json.dumps([{"path":"demo/ampr_zstd.index","size":1193}]).encode()
                size=0
            else:
                assert path in ("demo/ampr_zstd.index","demo/ampr_zstd-000.pak")
                p=usb/path
                with p.open("rb") as f:f.seek(off);b=f.read(k)
                size=p.stat().st_size
                if mismatch and path.endswith(".pak"):b=b"!" + b[1:]
            self.wfile.write(struct.pack(">4sIIQI",magic,0,id,size,len(b))+b)
with tempfile.TemporaryDirectory() as d,Server(("127.0.0.1",0),Handler) as server:
    tmp=Path(d);usb=tmp/"usb";fixture(usb/"demo")
    threading.Thread(target=server.serve_forever,daemon=True).start()
    try:
        mismatch=False
        for file in ("configure.py","bench.c"):(tmp/file).write_bytes(Path(file).read_bytes())
        subprocess.run(["python3","configure.py"],cwd=d,env=dict({k:v for k,v in os.environ.items() if k!="BNP_ROOT"},BNP_HOST="127.0.0.1",BNP_PORT=str(server.server_address[1]),MIB="1",ROUNDS="2"),check=True)
        subprocess.run(["cc","-DUSB_SHIFT=16","-DSKIP=4096","-DGAP=4096","-Wall","-Wextra","-Werror","-O2","-pthread",f'-DROOT="{usb}"',f'-DOUT="{tmp}"',"bench.c","-o","check"],cwd=d,check=True)
        for mismatch in (False,True):
            subprocess.run([str(tmp/"check")],cwd=d,timeout=60,check=True)
            out=next(tmp.glob("*.csv"))
            rows=list(csv.DictReader(out.read_text().splitlines()))
            assert len(rows)==(8 if mismatch else 96),[len(rows),[f.read_text() for f in tmp.glob("*.log")]]
            assert all(int(x["usb_bytes"])+int(x["lan_bytes"])==1048576 for x in rows)
            assert len(set((x["slot"],x["pass"]) for x in rows))==len(rows)
            assert all(int(x["jobs"])*int(x["group"])==256 for x in rows)
            if not mismatch:
                assert len(set(r["mode"] for r in rows))==12
            for x in rows:
                u,l=int(x["usb_bytes"]),int(x["lan_bytes"])
                assert l==4096*int(x['group'])*int(x["lan_requests"])
                if x['mode'].startswith(('reserve_', 'urgent_')):
                    cap=int(x["mode"].split("_")[1][:-1])<<16
                    assert u<=cap*int(x["usb_requests"])
                elif x["mode"] in ("adaptive","urgent","dual2_8M"):
                    assert u<=1048576*int(x["usb_requests"])
                elif x["mode"].startswith("pread"):
                    assert int(x["usb_requests"])==256
                assert float(x["max_stall_ms"])<=float(x["stall_ms"])
                assert float(x["startup_ms"])+float(x["stall_ms"])<=float(x["seconds"])*1000+.01
                if x["mode"]=="pread" and x["shuffled"]=="0":assert int(x["gaps"])==0
                if x["mode"].startswith("split"):assert int(x["usb_bytes"])==524288
                if x["mode"]=="usb25":assert int(x["usb_bytes"])==131072
                if x["mode"]=="usb75":assert int(x["usb_bytes"])==393216
                if mismatch:assert int(x["lan_bytes"])==0
            import contextlib,io
            with contextlib.redirect_stdout(io.StringIO()):
                summary=report(out)
            assert len(summary)==(10 if mismatch else 120)
            out.with_suffix(".summary.csv").unlink()
            print("PASS",len(rows),"rows, mismatch =",mismatch)
            out.unlink()
        (usb/"demo/ampr_zstd.index").write_bytes(b"AMPRZPK1"+bytes(120))
        assert subprocess.run([str(tmp/"check")],cwd=d).returncode==1
        print("PASS rejected corrupt index")
    finally:server.shutdown()
