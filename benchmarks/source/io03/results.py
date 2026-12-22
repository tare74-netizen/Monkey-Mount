import csv,ftplib,re,time,sys,tempfile,statistics
from pathlib import Path
host=sys.argv[1] if len(sys.argv)>1 else "192.168.100.18"
out=Path(tempfile.mkdtemp(prefix="Monkey-IO03-",dir=Path.home()))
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
        logs=[s for s in logs if re.fullmatch(r"monkey-io03-\d+-\d+\.log",s)]
        if len(sys.argv)>2:
            logs=[x for x in logs if x not in Path(sys.argv[2]).read_text().splitlines()]
        if not logs:
            if i>=6:sys.exit("No new 0.3 log. Check console.")
            time.sleep(3)
            continue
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
for sh,title in (("0","Sequential"),("1","Shuffled")):
    print(title,"first reads, mean of two runs")
    print("mode          total MB/s   USB    LAN   USB KiB/req   p95 ms   run1   run2")
    scores=[]
    for name in dict.fromkeys(r["mode"] for r in rows):
        a=[x for x in rows if x["mode"]==name and x["shuffled"]==sh and x["pass"]=="first" and x["status"]=="OK"]
        if len(a)!=2:continue
        def avg(k):return statistics.mean(float(x[k]) for x in a)
        kb=avg("usb_bytes")/max(1,avg("usb_requests"))/1024
        scores.append((avg("total_MB_s"),name,avg("usb_MB_s"),avg("lan_MB_s"),kb,avg("p95_job_us")/1000,*[float(x["total_MB_s"]) for x in a]))
    for total,name,u,l,k,p,a,b in sorted(scores,reverse=True):
        print(f"{name:13} {total:8.2f} {u:7.2f} {l:7.2f} {k:10.1f} {p:8.2f} {a:7.2f} {b:7.2f}")
for r in rows:
    if r["status"]!="OK":print(r["mode"],r["slot"],r["status"])
print(out)
