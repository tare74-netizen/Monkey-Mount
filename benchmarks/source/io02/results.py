import csv,ftplib,re,time,sys,tempfile,statistics
from pathlib import Path
host=sys.argv[1] if len(sys.argv)>1 else "192.168.100.18"
out=Path(tempfile.mkdtemp(prefix="Monkey-IO02-",dir=Path.home()))
print(out,flush=True)
def read(ftp,name):
    b=bytearray()
    ftp.retrbinary("RETR "+name,b.extend)
    (out/name).write_bytes(b)
    return b.decode(errors="replace")
base=None
for i in range(240):
    with ftplib.FTP(timeout=15) as f:
        f.connect(host,2121)
        f.login()
        f.cwd("/data")
        logs=[s.split("/")[-1] for s in f.nlst()]
        logs=[s for s in logs if re.fullmatch(r"monkey-io02-\d+-\d+\.log",s)]
        if not logs:sys.exit("No 0.2 log yet. Check PS5 and retry.")
        if base is None:base=max(logs,key=lambda s:tuple(map(int,s[:-4].split("-")[-2:])))[:-4]
        log=read(f,base+".log")
        print(base,log.splitlines()[-2:],flush=True)
        if "DONE errors=" in log:
            data=read(f,base+".csv")
            break
        if any(x in log for x in ("Insufficient","Invalid USB","No AMPR","Overlapping")):sys.exit(log)
    time.sleep(10)
else:sys.exit("Incomplete run. Check saved log.")
rows=list(csv.DictReader(data.splitlines()))
print("rows",len(rows),"network verified", "BNP2 verified" in log)
print("MB/s means             seq-first seq-repeat shuffle-first shuffle-repeat")
for name in dict.fromkeys(r["mode"] for r in rows):
    vals=[]
    for sh in ("0","1"):
        for p in ("first","repeat"):
            v=[float(r["total_MB_s"]) for r in rows if r["mode"]==name and r["shuffled"]==sh and r["pass"]==p and r["status"]=="OK"]
            vals.append("%10.2f"%statistics.mean(v) if len(v)==2 else "        --")
    print(f"{name:20}",*vals)
for r in rows:
    if r["status"]!="OK":print(r["mode"],r["slot"],r["status"])
print(out)
