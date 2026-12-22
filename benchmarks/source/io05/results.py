import csv,ftplib,re,time,sys,tempfile,statistics
from pathlib import Path
host=sys.argv[1] if len(sys.argv)>1 else "192.168.100.18"
out=Path(tempfile.mkdtemp(prefix="Monkey-IO05-",dir=Path.home()))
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
        logs=[s for s in logs if re.fullmatch(r"monkey-io05-\d+-\d+\.log",s)]
        if len(sys.argv)>2:
            logs=[x for x in logs if x not in Path(sys.argv[2]).read_text().splitlines()]
        if not logs:
            if i>=6:sys.exit("No new 0.5 log. Check console.")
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
from analyze import report
print("Network verified", "BNP2 verified" in log)
report(out/(base+".csv"))
print(out)
